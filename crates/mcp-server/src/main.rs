use axum::{
    Json, Router,
    body::Body,
    extract::{Path as AxumPath, Query, State},
    http::{HeaderMap, Request, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{delete, get, post, put},
};
use chrono::{DateTime, Duration, NaiveDate, NaiveTime, Utc};
use log_inbox_core::{
    DAILY_EVIDENCE_LIMIT,
    auth::{
        DASHBOARD_SCOPES, generate_session_credentials, hash_owner_secret, verify_owner_secret,
    },
    daily::{render_daily_path, resolve_day, resolve_local_time},
    models::{
        ApplyOperation, ContextComparison, ContextMapping, DailyDay, DailyRevisionContent,
        IgnoredContextIdentity, LinkSelector, LogQuery, PrepareApplyOperation, ProposalRevision,
        StoredLogEvent, WorkspaceProfile,
    },
    settings::Settings,
    store::Store,
    workspace::{InspectedWorkspace, MarkdownPathMode, normalize_knowledge_collection_paths},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    env,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

mod agent_setup;
mod daily_writer;
#[cfg(test)]
mod evaluation;
mod generation;
mod glossary;
mod history;
pub mod knowledge;
mod knowledge_capture;
mod knowledge_promotion;
mod llm;
mod migration;
mod providers;

#[derive(Clone)]
struct AppState {
    store: Store,
    llm_config: Option<llm::LlmConfig>,
    legacy_proposal_dir: Option<PathBuf>,
    legacy_support_files: Vec<(String, PathBuf)>,
    apply_lock: Arc<Mutex<()>>,
    knowledge_write_lock: Arc<Mutex<()>>,
    daily_generation_lock: Arc<tokio::sync::Mutex<()>>,
    generation_cancel: generation::CancelState,
    refocus: RefocusConfig,
    workspace: InspectedWorkspace,
}

#[derive(Clone)]
struct RefocusConfig {
    allowed_hosts: HashSet<String>,
    allowed_origins: HashSet<String>,
}

struct EffectiveDailyWindow {
    timezone: String,
    start_utc: DateTime<Utc>,
    end_utc: DateTime<Utc>,
    destination_path: String,
}

impl RefocusConfig {
    fn from_env(store: &Store) -> anyhow::Result<Self> {
        let owner_secret = env::var("LOG_INBOX_OWNER_SECRET").map_err(|_| {
            anyhow::anyhow!("LOG_INBOX_OWNER_SECRET is required and must contain at least 20 bytes")
        })?;
        match store.owner_secret_hash()? {
            None => store.set_owner_secret_hash(&hash_owner_secret(&owner_secret)?)?,
            Some(hash) if verify_owner_secret(&owner_secret, &hash) => {}
            Some(_) if env::var("LOG_INBOX_ROTATE_OWNER_SECRET").as_deref() == Ok("1") => {
                store.set_owner_secret_hash(&hash_owner_secret(&owner_secret)?)?;
            }
            Some(_) => anyhow::bail!(
                "configured owner secret does not match; set LOG_INBOX_ROTATE_OWNER_SECRET=1 for an explicit rotation"
            ),
        }
        let allowed_hosts = env_list("LOG_INBOX_ALLOWED_HOSTS", "127.0.0.1:8788,localhost:8788");
        let allowed_origins = env_list(
            "LOG_INBOX_ALLOWED_ORIGINS",
            "http://127.0.0.1:8788,http://localhost:8788",
        );
        Ok(Self {
            allowed_hosts,
            allowed_origins,
        })
    }
}

fn env_list(name: &str, fallback: &str) -> HashSet<String> {
    env::var(name)
        .unwrap_or_else(|_| fallback.to_owned())
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

#[derive(Debug, Deserialize)]
struct LoginRequest {
    owner_secret: String,
    #[serde(default)]
    remember_me: bool,
}

#[derive(Debug, Deserialize)]
struct ManualDailyEntryRequest {
    text: String,
    #[serde(default)]
    references: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct EvidenceDecisionRequest {
    expected_revision_id: String,
    disposition: String,
    related_event_id: Option<String>,
    reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct EvidenceDecisionBatchRequest {
    expected_revision_id: String,
    decisions: Vec<EvidenceDecisionBatchItem>,
}

#[derive(Debug, Deserialize)]
struct EvidenceDecisionBatchItem {
    event_id: String,
    disposition: String,
}

#[derive(Debug, Deserialize)]
struct ExpectedRevisionRequest {
    expected_revision_id: String,
}

#[derive(Debug, Deserialize)]
struct EditDailyCandidateRequest {
    expected_revision_id: String,
    content: DailyRevisionContent,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct KnowledgeExcerptExclusionRequest {
    workstream_id: String,
    note_path: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct GenerateDailyRequest {
    preparation_mode: Option<llm::PreparationMode>,
    #[serde(default)]
    replace_edited: bool,
    connection_id: Option<String>,
    model: Option<String>,
    #[serde(default)]
    reference_mode: generation::ReferenceMode,
    expected_revision_id: Option<String>,
    context_exclusions: Option<Vec<KnowledgeExcerptExclusionRequest>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct StartContextComparisonRequest {
    expected_revision_id: String,
    connection_id: Option<String>,
    model: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DecideContextComparisonRequest {
    expected_revision_id: String,
    usefulness: String,
    less_editing: String,
    continue_with: String,
    note: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DailyOverviewQuery {
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ApplyDailyRequest {
    expected_revision_id: String,
    expected_revision_content_hash: String,
    #[serde(default)]
    expected_review_projection_hash: Option<String>,
    destination_path: String,
    expected_old_block_hash: Option<String>,
    intended_new_block_hash: String,
    expected_target_exists: bool,
    expected_original_content_hash: String,
    expected_updated_content_hash: String,
}

struct DailyApplyMaterial {
    profile: WorkspaceProfile,
    day: DailyDay,
    revision: ProposalRevision,
    target: PathBuf,
    target_exists: bool,
    template_used: Option<String>,
    original_content: Vec<u8>,
    plan: daily_writer::ManagedBlockPlan,
    review_projection_hash: String,
    review_preview_markdown: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct WorkspaceSettingsDraft {
    #[serde(default)]
    markdown_sync_enabled: Option<bool>,
    timezone: String,
    daily_root: String,
    daily_pattern: String,
    template_path: Option<String>,
    link_style: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveWorkspaceSettingsRequest {
    settings: WorkspaceSettingsDraft,
    preview_digest: String,
    expected_profile_id: Option<String>,
    expected_updated_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveAutomationSettingsRequest {
    enabled: bool,
    generation_time: String,
    catch_up_days: u16,
    raw_retention_days: u16,
    audit_retention_days: u16,
    recovery_retention_days: u16,
    expected_updated_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentGuidanceRequest {
    fields: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EvidenceMetadataOverrideRequest {
    field: String,
    value: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RemoveEvidenceMetadataOverrideRequest {
    field: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct KnowledgeCollectionDraft {
    label: String,
    purpose: String,
    roots: Vec<String>,
    #[serde(default)]
    exclusions: Vec<String>,
    enabled: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveKnowledgeCollectionRequest {
    collection: KnowledgeCollectionDraft,
    preview_digest: String,
    expected_updated_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteKnowledgeCollectionRequest {
    expected_updated_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
struct KnowledgeFolderQuery {
    query: String,
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct KnowledgeReviewQuery {
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct KnowledgeNoteQuery {
    query: String,
    limit: Option<usize>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct ContextMappingDraft {
    field: String,
    value: String,
    canonical_note_path: String,
    #[serde(default = "default_true")]
    enabled: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveContextMappingRequest {
    mapping: ContextMappingDraft,
    expected_updated_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteContextMappingRequest {
    expected_updated_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct IgnoreContextIdentityRequest {
    field: String,
    value: String,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with(tracing_subscriber::fmt::layer())
        .init();

    let settings = Settings::from_env();
    let store = Store::open(settings.database_path())?;
    let refocus = RefocusConfig::from_env(&store)?;
    let configured_root = env::var_os("LOG_INBOX_WORKSPACE_DIR")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/workspace"));
    let workspace = InspectedWorkspace::inspect(&configured_root)?;
    let legacy_proposal_dir = env::var_os("LOG_INBOX_MIGRATION_PROPOSAL_DIR")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            let pending = workspace
                .canonical_root()
                .join("00 Inbox/Log Inbox/pending");
            pending.is_dir().then_some(pending)
        });
    let state = AppState {
        store,
        llm_config: llm::LlmConfig::from_env(),
        legacy_proposal_dir,
        legacy_support_files: [
            ("context_file", "LOG_INBOX_MIGRATION_CONTEXT_FILE"),
            (
                "product_index_file",
                "LOG_INBOX_MIGRATION_PRODUCT_INDEX_FILE",
            ),
        ]
        .into_iter()
        .filter_map(|(kind, name)| {
            env::var_os(name)
                .filter(|path| !path.is_empty())
                .map(|path| (kind.to_owned(), PathBuf::from(path)))
        })
        .collect(),
        apply_lock: Arc::new(Mutex::new(())),
        knowledge_write_lock: Arc::new(Mutex::new(())),
        daily_generation_lock: Arc::new(tokio::sync::Mutex::new(())),
        generation_cancel: Arc::new(Mutex::new(None)),
        refocus,
        workspace,
    };
    state.store.interrupt_generation_attempts(Utc::now())?;
    recover_daily_applies(&state);
    match state
        .store
        .recover_interrupted_daily_schedule_runs(Utc::now())
    {
        Ok(count) if count > 0 => {
            tracing::warn!(count, "Recovered interrupted Daily preparation runs")
        }
        Ok(_) => {}
        Err(error) => {
            tracing::warn!(error = %error, "Could not recover interrupted Daily preparation runs")
        }
    }
    let scheduler_state = state.clone();
    tokio::spawn(async move {
        run_daily_scheduler(scheduler_state).await;
    });

    let app = build_router(state);

    let addr: SocketAddr = "0.0.0.0:8788".parse()?;
    tracing::info!(%addr, "starting mcp server");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}

fn build_router(state: AppState) -> Router {
    Router::new()
        .merge(providers::routes())
        .merge(knowledge_capture::routes())
        .merge(knowledge_promotion::routes())
        .route("/", get(dashboard_page))
        .route("/time-report", get(time_report_page))
        .route("/settings", get(dashboard_page))
        .route("/glossary", get(glossary_page))
        .route("/space", get(space_page))
        .route("/api/v2/space", get(refocus_space))
        .route(
            "/api/v2/space/tidy",
            get(refocus_space_tidy_list).post(refocus_space_tidy),
        )
        .route("/api/v2/space/removed", get(refocus_space_removed))
        .route(
            "/api/v2/space/start-over/preview",
            get(refocus_space_start_over_preview),
        )
        .route("/api/v2/space/start-over", post(refocus_space_start_over))
        .route(
            "/api/v2/space/snapshots/{id}/restore",
            post(refocus_space_snapshot_restore),
        )
        .route(
            "/api/v2/space/tidy/{id}/undo",
            post(refocus_space_tidy_undo),
        )
        .route(
            "/api/v2/space/hints/dismiss",
            post(refocus_space_dismiss_hint),
        )
        .route("/api/v2/space/import", post(refocus_space_import))
        .route("/api/v2/space/suggestions", get(refocus_space_suggestions))
        .route("/api/v2/space/nodes", post(refocus_space_create))
        .route("/api/v2/space/{id}", get(refocus_space_node))
        .route("/api/v2/space/{id}/body", put(refocus_space_save_body))
        .route("/api/v2/space/{id}/history", get(refocus_space_history))
        .route(
            "/api/v2/space/{id}/delete-preview",
            get(refocus_space_delete_preview),
        )
        .route("/api/v2/space/{id}/delete", post(refocus_space_delete))
        .route(
            "/api/v2/space/{id}/history/{revision}/restore",
            post(refocus_space_restore),
        )
        .route("/assets/{name}", get(dashboard_asset))
        .route("/favicon.ico", get(favicon))
        .route("/health", get(health))
        .route("/api/v2/auth/login", post(refocus_login))
        .route("/api/v2/auth/session", get(refocus_session))
        .route("/api/v2/auth/logout", post(refocus_logout))
        .route(
            "/api/v2/settings/workspace",
            get(refocus_workspace_settings).put(refocus_save_workspace_settings),
        )
        .route(
            "/api/v2/settings/workspace/preview",
            post(refocus_preview_workspace_settings),
        )
        .route(
            "/api/v2/settings/automation",
            get(refocus_automation_settings).put(refocus_save_automation_settings),
        )
        .route(
            "/api/v2/settings/agent-guidance",
            get(refocus_agent_guidance).put(refocus_save_agent_guidance),
        )
        .route(
            "/api/v2/settings/agent-connections",
            get(refocus_agent_connections),
        )
        .route("/api/v2/time-report", get(refocus_time_report))
        .route(
            "/api/v2/manual-entries",
            axum::routing::post(refocus_add_quick_add),
        )
        .route(
            "/api/v2/manual-entries/{event_id}",
            axum::routing::delete(refocus_delete_quick_add).put(refocus_update_quick_add),
        )
        .route(
            "/api/v2/time-report/rewrite",
            axum::routing::post(refocus_rewrite_time_report),
        )
        .route(
            "/api/v2/time-report/override",
            axum::routing::put(refocus_save_time_report_override),
        )
        .route(
            "/api/v2/knowledge/collections",
            get(refocus_knowledge_collections).post(refocus_create_knowledge_collection),
        )
        .route(
            "/api/v2/knowledge/collections/preview",
            post(refocus_preview_knowledge_collection),
        )
        .route(
            "/api/v2/knowledge/collections/{id}",
            put(refocus_update_knowledge_collection).delete(refocus_delete_knowledge_collection),
        )
        .route("/api/v2/knowledge/folders", get(refocus_knowledge_folders))
        .route("/api/v2/knowledge/review", get(refocus_knowledge_review))
        .route("/api/v2/knowledge/notes", get(refocus_knowledge_notes))
        .route(
            "/api/v2/knowledge/mappings",
            post(refocus_create_context_mapping),
        )
        .route(
            "/api/v2/knowledge/mappings/{id}",
            put(refocus_update_context_mapping).delete(refocus_delete_context_mapping),
        )
        .route(
            "/api/v2/knowledge/ignored",
            post(refocus_ignore_context_identity),
        )
        .route(
            "/api/v2/knowledge/ignored/{id}",
            axum::routing::delete(refocus_reopen_context_identity),
        )
        .route(
            "/api/v2/migration/cutover",
            get(refocus_cutover_report).post(refocus_commit_cutover),
        )
        .route("/api/v2/daily/overview", get(refocus_daily_overview))
        .route("/api/v2/daily-months/{month}", get(refocus_daily_month))
        .route("/api/v2/activity/latest", get(refocus_activity_latest))
        .route("/api/v2/history/search", get(history::search))
        .route("/api/v2/daily/{date}/activity/{id}", get(history::activity))
        .route(
            "/api/v2/settings/dashboard",
            get(history::preferences).put(history::save_preferences),
        )
        .route("/api/v2/daily/{date}", get(refocus_daily_day))
        .route("/api/v2/daily/{date}/context", get(refocus_daily_context))
        .route(
            "/api/v2/daily/{date}/apply-preview",
            get(refocus_daily_apply_preview),
        )
        .route("/api/v2/daily/{date}/apply", post(refocus_daily_apply))
        .route(
            "/api/v2/daily/{date}/apply/{operation_id}/retry",
            post(refocus_retry_daily_apply),
        )
        .route(
            "/api/v2/daily/{date}/generate",
            post(refocus_generate_daily),
        )
        .route(
            "/api/v2/daily/{date}/activity-record",
            post(refocus_create_activity_record),
        )
        .route(
            "/api/v2/daily/{date}/generation/{attempt_id}/cancel",
            post(generation::cancel),
        )
        .route(
            "/api/v2/daily/{date}/context-comparisons",
            post(refocus_start_context_comparison),
        )
        .route(
            "/api/v2/daily/{date}/context-comparisons/{comparison_id}/decision",
            post(refocus_decide_context_comparison),
        )
        .route(
            "/api/v2/daily/{date}/manual",
            post(refocus_create_manual_entry),
        )
        .route(
            "/api/v2/daily/{date}/manual/{entry_id}",
            delete(refocus_delete_manual_entry),
        )
        .route("/api/v2/daily/{date}/review", post(refocus_review_daily))
        .route(
            "/api/v2/daily/{date}/dismiss",
            post(refocus_dismiss_daily).delete(refocus_reopen_daily),
        )
        .route(
            "/api/v2/daily/{date}/evidence",
            put(refocus_decide_daily_evidence_batch),
        )
        .route(
            "/api/v2/daily/{date}/evidence/{event_id}",
            put(refocus_decide_daily_evidence).delete(refocus_reopen_daily_evidence),
        )
        .route(
            "/api/v2/daily/{date}/evidence/{event_id}/metadata",
            put(refocus_save_evidence_metadata).delete(refocus_remove_evidence_metadata),
        )
        .route(
            "/api/v2/daily/{date}/late-evidence",
            post(refocus_defer_daily_evidence_batch)
                .delete(refocus_reopen_deferred_daily_evidence_batch),
        )
        .route(
            "/api/v2/daily/{date}/late-evidence/{event_id}",
            post(refocus_defer_daily_evidence).delete(refocus_reopen_deferred_daily_evidence),
        )
        .route(
            "/api/v2/daily/{date}/candidate",
            put(refocus_edit_daily_candidate),
        )
        .layer(middleware::from_fn(log_request_response))
        .with_state(state)
}

async fn log_request_response(request: Request<Body>, next: Next) -> Response {
    let method = request.method().clone();
    let uri = request.uri().clone();
    tracing::info!(%method, %uri, "incoming request");

    let started = std::time::Instant::now();
    let response = next.run(request).await;
    tracing::info!(
        %method,
        %uri,
        status = response.status().as_u16(),
        latency_ms = started.elapsed().as_millis(),
        "outgoing response"
    );
    response
}

async fn health() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}

async fn refocus_login(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<LoginRequest>,
) -> Result<Response, ApiError> {
    validate_request_boundary(&state.refocus, &headers, true)?;
    let owner_hash = state
        .store
        .owner_secret_hash()
        .map_err(|error| ApiError::internal(error.to_string()))?
        .ok_or_else(|| ApiError::internal("owner authentication is not initialized"))?;
    if !verify_owner_secret(&input.owner_secret, &owner_hash) {
        return Err(ApiError::unauthorized("owner secret is not valid"));
    }
    let credentials = generate_session_credentials();
    let (idle_ttl, absolute_ttl, cookie_max_age) = if input.remember_me {
        (Duration::days(30), Duration::days(30), 30 * 24 * 60 * 60)
    } else {
        (Duration::minutes(30), Duration::hours(8), 8 * 60 * 60)
    };
    state
        .store
        .create_dashboard_session(
            &credentials,
            &DASHBOARD_SCOPES
                .iter()
                .map(|scope| (*scope).to_owned())
                .collect::<Vec<_>>(),
            Utc::now(),
            idle_ttl,
            absolute_ttl,
        )
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let secure = if request_uses_https(&headers) {
        "; Secure"
    } else {
        ""
    };
    let cookie = format!(
        "log_inbox_session={}; Path=/; HttpOnly; SameSite=Strict; Max-Age={cookie_max_age}{secure}",
        credentials.session_token,
    );
    Ok((
        [(header::SET_COOKIE, cookie)],
        Json(json!({ "csrf_token": credentials.csrf_token, "expires_in_seconds": cookie_max_age })),
    )
        .into_response())
}

async fn refocus_session(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    validate_request_boundary(&state.refocus, &headers, false)?;
    let token = session_cookie(&headers)
        .ok_or_else(|| ApiError::unauthorized("dashboard session cookie is missing"))?;
    let (session, csrf_token) = state
        .store
        .refresh_dashboard_session_csrf(token, "logs:read", Utc::now(), Duration::days(30))
        .map_err(|_| ApiError::unauthorized("dashboard session is not authorized"))?;
    Ok(Json(json!({
        "authenticated": true,
        "scopes": session.scopes,
        "absolute_expires_at": session.absolute_expires_at,
        "csrf_token": csrf_token
    })))
}

async fn refocus_logout(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    authorize_refocus(&state, &headers, "logs:read", true)?;
    let token = session_cookie(&headers)
        .ok_or_else(|| ApiError::unauthorized("dashboard session cookie is missing"))?;
    state
        .store
        .revoke_dashboard_session(token)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let secure = if request_uses_https(&headers) {
        "; Secure"
    } else {
        ""
    };
    let cookie =
        format!("log_inbox_session=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0{secure}");
    Ok(([(header::SET_COOKIE, cookie)], StatusCode::NO_CONTENT).into_response())
}

async fn refocus_workspace_settings(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "logs:read", false)?;
    let workspace = inspect_refocus_workspace(&state)?;
    let active = state
        .store
        .active_workspace_profile()
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let binding_matches = active
        .as_ref()
        .is_some_and(|profile| profile.root_binding == workspace.root_binding());
    Ok(Json(json!({
        "workspace_path": workspace.canonical_root().display().to_string(),
        "active_profile": active,
        "binding_matches": binding_matches
    })))
}

async fn refocus_automation_settings(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "logs:read", false)?;
    let profile = active_refocus_workspace(&state)?;
    let settings = state
        .store
        .daily_automation_settings(&profile.id)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let saved = settings.updated_at != DateTime::<Utc>::UNIX_EPOCH;
    let recent_runs = state
        .store
        .daily_schedule_runs(&profile.id, 14)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    Ok(Json(json!({
        "settings": settings,
        "saved": saved,
        "recent_runs": recent_runs,
        "writes_markdown_automatically": false
    })))
}

async fn refocus_save_automation_settings(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<SaveAutomationSettingsRequest>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "settings:write", true)?;
    let profile = active_refocus_workspace(&state)?;
    let settings = state
        .store
        .save_daily_automation_settings(
            &profile.id,
            input.enabled,
            input.generation_time.trim(),
            input.catch_up_days,
            input.raw_retention_days,
            input.audit_retention_days,
            input.recovery_retention_days,
            input.expected_updated_at,
        )
        .map_err(|error| ApiError::conflict(error.to_string()))?;
    let requeued_failed_runs = state
        .store
        .retry_all_failed_daily_schedule_runs(&profile.id, Utc::now())
        .map_err(|error| ApiError::internal(error.to_string()))?;
    Ok(Json(json!({
        "settings": settings,
        "saved": true,
        "requeued_failed_runs": requeued_failed_runs,
        "writes_markdown_automatically": false
    })))
}

async fn refocus_agent_guidance(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "logs:read", false)?;
    let profile = active_refocus_workspace(&state)?;
    let fields = state
        .store
        .agent_metadata_fields(&profile.id)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let result = state
        .store
        .query_logs(LogQuery {
            source: None,
            since: Some(Utc::now() - Duration::days(30)),
            level: None,
            query: None,
            limit: Some(500),
        })
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let total = result.events.len();
    let coverage = fields
        .iter()
        .map(|field| {
            let present = result
                .events
                .iter()
                .filter(|event| metadata_has_value(&event.metadata, field))
                .count();
            json!({"field":field,"present":present,"missing":total.saturating_sub(present)})
        })
        .collect::<Vec<_>>();
    let mut grouped = BTreeMap::<String, Vec<_>>::new();
    for event in &result.events {
        grouped.entry(event.source.clone()).or_default().push(event);
    }
    let producers = grouped
        .into_iter()
        .map(|(source, events)| {
            let agents = events
                .iter()
                .filter_map(|event| event.metadata.get("agent").and_then(Value::as_str))
                .collect::<BTreeSet<_>>();
            let missing = fields
                .iter()
                .filter_map(|field| {
                    let count = events
                        .iter()
                        .filter(|event| !metadata_has_value(&event.metadata, field))
                        .count();
                    (count > 0).then(|| json!({"field":field,"missing":count}))
                })
                .collect::<Vec<_>>();
            json!({"source":source,"events":events.len(),"agents":agents,"missing":missing})
        })
        .collect::<Vec<_>>();
    Ok(Json(
        json!({"fields": fields, "available_fields": log_inbox_core::agent_metadata::METADATA_FIELDS, "snippet": agent_guidance_snippet(&fields), "coverage":coverage,"sample_size":total,"sample_truncated":result.truncated,"producers":producers}),
    ))
}

/// Ready-to-copy setup per agent type and when each type last reported.
async fn refocus_agent_connections(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "logs:read", false)?;
    let profile = active_refocus_workspace(&state)?;
    let fields = state
        .store
        .agent_metadata_fields(&profile.id)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let last_seen = state
        .store
        .source_last_seen()
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let public_ingest_url = std::env::var("LOG_INBOX_PUBLIC_INGEST_URL").ok();
    let mut connections = agent_setup::agent_connections(
        &fields,
        &last_seen,
        public_ingest_url.as_deref(),
        &known_space_names(&state, &profile.id),
    );
    connections["latest_report"] = state
        .store
        .latest_original_report()
        .map_err(|error| ApiError::internal(error.to_string()))?
        .unwrap_or(Value::Null);
    Ok(Json(connections))
}

#[derive(Debug, Deserialize)]
struct TimeReportQuery {
    from: NaiveDate,
    to: NaiveDate,
    #[serde(default)]
    weekdays_only: bool,
    /// Comma-separated projects or repositories to leave out of this request only.
    #[serde(default)]
    exclude_projects: String,
    /// Comma-separated sources or agent prefixes (such as `claude-code`).
    #[serde(default)]
    exclude_sources: String,
    #[serde(default)]
    format: Option<String>,
}

fn comma_list(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .take(50)
        .map(str::to_owned)
        .collect()
}

async fn refocus_time_report(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(input): Query<TimeReportQuery>,
) -> Result<Response, ApiError> {
    authorize_refocus(&state, &headers, "logs:read", false)?;
    let profile = active_refocus_workspace(&state)?;
    let filters = log_inbox_core::time_report::PeriodFilters {
        weekdays_only: input.weekdays_only,
        exclude_projects: comma_list(&input.exclude_projects),
        exclude_sources: comma_list(&input.exclude_sources),
    };
    let store = state.store.clone();
    let report = tokio::task::spawn_blocking(move || {
        store.time_report(
            &profile.id,
            &profile.timezone,
            input.from,
            input.to,
            filters,
        )
    })
    .await
    .map_err(|error| ApiError::internal(error.to_string()))?
    .map_err(|error| ApiError::bad_request(error.to_string()))?;
    if input.format.as_deref() == Some("csv") {
        let filename = format!("time-report-{}-{}.csv", report.from, report.to);
        return Ok((
            [
                (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_owned()),
                (
                    header::CONTENT_DISPOSITION,
                    format!("attachment; filename=\"{filename}\""),
                ),
            ],
            log_inbox_core::time_report::to_csv(&report),
        )
            .into_response());
    }
    Ok(Json(report).into_response())
}

#[derive(Debug, Deserialize)]
struct TimeReportRewriteRequest {
    date: NaiveDate,
    /// Row keys to rewrite; all work rows of the day when empty.
    #[serde(default)]
    keys: Vec<String>,
    /// Also replace descriptions the owner already edited.
    #[serde(default)]
    force: bool,
}

/// Rewrite a day's row descriptions with the default Daily model and save them
/// as owner-editable overrides. Hours and evidence are unchanged.
async fn refocus_rewrite_time_report(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<TimeReportRewriteRequest>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "draft:generate", true)?;
    let profile = active_refocus_workspace(&state)?;
    let report = state
        .store
        .time_report(
            &profile.id,
            &profile.timezone,
            input.date,
            input.date,
            log_inbox_core::time_report::PeriodFilters::default(),
        )
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    let candidates = report
        .days
        .into_iter()
        .flat_map(|day| day.rows)
        .filter(|row| {
            !row.flags.contains(&"lifecycle_only")
                && !row.manual
                && !row.event_ids.is_empty()
                && (input.keys.is_empty() || input.keys.contains(&row.key))
        })
        .collect::<Vec<_>>();
    let (rows, kept): (Vec<_>, Vec<_>) = candidates
        .into_iter()
        .partition(|row| input.force || row.override_description.is_none());
    let mut skipped = kept.into_iter().map(|row| row.key).collect::<Vec<_>>();
    let mut rows = rows;
    if rows.len() > 12 {
        skipped.extend(rows.split_off(12).into_iter().map(|row| row.key));
    }
    if rows.is_empty() {
        return Err(ApiError::bad_request(
            "Nothing to rewrite: these rows already have your own description",
        ));
    }
    let resolved = providers::resolve(&state, &profile.id, None, None)
        .await?
        .ok_or_else(|| {
            ApiError::unprocessable("Choose a default model under Settings → Generation first")
        })?;
    let mut inputs = Vec::with_capacity(rows.len());
    for row in &rows {
        let events = state
            .store
            .get_events_by_ids(&row.event_ids)
            .map_err(|error| ApiError::internal(error.to_string()))?;
        let reports = events
            .iter()
            .rev()
            .filter(|event| !log_inbox_core::time_report::is_lifecycle_signal(event))
            .map(|event| {
                log_inbox_core::redaction::redact_text(
                    event
                        .metadata
                        .get("outcome")
                        .and_then(Value::as_str)
                        .unwrap_or(&event.message),
                )
            })
            .collect();
        inputs.push(llm::TimeSheetRowInput {
            project: row.project.clone(),
            work_item: row.work_item.clone(),
            reports,
        });
    }
    let descriptions = llm::describe_time_sheet_rows(&resolved.config, &inputs)
        .await
        .map_err(ApiError::unprocessable)?;
    let mut saved = Vec::new();
    for (row, description) in rows.iter().zip(descriptions) {
        state
            .store
            .save_time_report_override(
                &profile.id,
                input.date,
                &row.key,
                row.override_minutes,
                Some(&description),
            )
            .map_err(|error| ApiError::internal(error.to_string()))?;
        saved.push(json!({"key": row.key, "description": description}));
    }
    Ok(Json(json!({
        "rows": saved,
        "skipped_keys": skipped,
        "model": resolved.provenance["model"],
        "provider": resolved.provenance["provider"],
    })))
}

#[derive(Debug, Deserialize)]
struct TimeReportOverrideRequest {
    date: NaiveDate,
    key: String,
    minutes: Option<i64>,
    description: Option<String>,
}

async fn refocus_save_time_report_override(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<TimeReportOverrideRequest>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "review:write", true)?;
    let profile = active_refocus_workspace(&state)?;
    state
        .store
        .save_time_report_override(
            &profile.id,
            input.date,
            &input.key,
            input.minutes,
            input.description.as_deref(),
        )
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    Ok(Json(json!({"saved": true})))
}

#[derive(Debug, Deserialize)]
struct ManualEntryRequest {
    /// A quick-add line such as `[Product › Feature] customer call 45m yesterday`.
    line: Option<String>,
    date: Option<NaiveDate>,
    minutes: Option<i64>,
    path: Option<Vec<String>>,
    description: Option<String>,
    /// The duration is optional: a line or entry without one is a note that adds no time.
    note: Option<bool>,
}

fn parse_manual_entry_request(
    profile: &WorkspaceProfile,
    input: &ManualEntryRequest,
) -> Result<log_inbox_core::manual_entry::ParsedEntry, ApiError> {
    let timezone: chrono_tz::Tz = profile
        .timezone
        .parse()
        .map_err(|_| ApiError::internal("workspace timezone is invalid"))?;
    let today = Utc::now().with_timezone(&timezone).date_naive();
    if let Some(line) = &input.line {
        log_inbox_core::manual_entry::parse_line_with(
            line,
            today,
            input.date,
            input.note != Some(true),
        )
    } else {
        match (input.date, input.minutes) {
            (Some(date), minutes) if minutes.is_some() || input.note == Some(true) => {
                log_inbox_core::manual_entry::parse_structured_note(
                    date,
                    minutes,
                    input.path.as_deref().unwrap_or_default(),
                    input.description.as_deref().unwrap_or_default(),
                    today,
                )
            }
            _ => Err(anyhow::anyhow!(
                "Send a line, or a date, minutes, path and description"
            )),
        }
    }
    .map_err(|error| ApiError::bad_request(error.to_string()))
}

/// Add time by hand. Stored as a normal `owner/manual` event.
async fn refocus_add_quick_add(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<ManualEntryRequest>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "review:write", true)?;
    let profile = active_refocus_workspace(&state)?;
    let parsed = parse_manual_entry_request(&profile, &input)?;
    let store = state.store.clone();
    let workspace = profile.id.clone();
    let zone = profile.timezone.clone();
    let entry = parsed.clone();
    let event =
        tokio::task::spawn_blocking(move || store.add_manual_entry(&workspace, &zone, &entry))
            .await
            .map_err(|error| ApiError::internal(error.to_string()))?
            .map_err(|error| ApiError::internal(error.to_string()))?;
    Ok(Json(json!({"event_id": event.id, "entry": parsed})))
}

/// Edit a manual entry: a new event supersedes the old one in one transaction.
async fn refocus_update_quick_add(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(event_id): AxumPath<String>,
    Json(input): Json<ManualEntryRequest>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "review:write", true)?;
    let profile = active_refocus_workspace(&state)?;
    let parsed = parse_manual_entry_request(&profile, &input)?;
    let store = state.store.clone();
    let workspace = profile.id.clone();
    let zone = profile.timezone.clone();
    let entry = parsed.clone();
    let event = tokio::task::spawn_blocking(move || {
        store.update_manual_entry(&workspace, &zone, &event_id, &entry)
    })
    .await
    .map_err(|error| ApiError::internal(error.to_string()))?
    .map_err(|error| ApiError::bad_request(error.to_string()))?
    .ok_or_else(|| ApiError::not_found("That entry no longer exists"))?;
    Ok(Json(json!({"event_id": event.id, "entry": parsed})))
}

/// Split owner notes out of Daily evidence; returns the notes.
fn take_owner_notes(
    events: &mut Vec<log_inbox_core::models::StoredLogEvent>,
) -> Vec<log_inbox_core::models::StoredLogEvent> {
    let notes = events
        .iter()
        .filter(|event| log_inbox_core::manual_entry::is_owner_note(event))
        .cloned()
        .collect();
    events.retain(|event| !log_inbox_core::manual_entry::is_owner_note(event));
    notes
}

/// Undo a manual entry. Other events cannot be removed here.
async fn refocus_delete_quick_add(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(event_id): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "review:write", true)?;
    let store = state.store.clone();
    let removed = tokio::task::spawn_blocking(move || store.delete_manual_entry(&event_id))
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    if !removed {
        return Err(ApiError::not_found("That entry no longer exists"));
    }
    Ok(Json(json!({"deleted": true})))
}

// ---- Space: the product/feature tree grown from what agents report ----

fn space_date(timestamp: Option<DateTime<Utc>>, timezone: &str) -> Option<String> {
    let tz: chrono_tz::Tz = timezone.parse().unwrap_or(chrono_tz::UTC);
    timestamp.map(|t| t.with_timezone(&tz).date_naive().to_string())
}

/// `(product, features)` pairs for the agent setup text. Best effort.
fn known_space_names(state: &AppState, workspace: &str) -> Vec<(String, Vec<String>)> {
    let Ok(snapshot) = log_inbox_core::space::snapshot(&state.store, workspace) else {
        return Vec::new();
    };
    snapshot
        .nodes
        .iter()
        .filter(|node| node.kind == "product")
        .map(|product| {
            let features = log_inbox_core::space::subtree(&snapshot, product.id)
                .into_iter()
                .skip(1)
                .filter_map(|id| snapshot.nodes.iter().find(|node| node.id == id))
                .map(|node| node.name.clone())
                .take(60)
                .collect();
            (product.name.clone(), features)
        })
        .collect()
}

async fn refocus_space(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "logs:read", false)?;
    let profile = active_refocus_workspace(&state)?;
    let store = state.store.clone();
    let workspace = state.workspace.clone();
    let body = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
        // One-time (per version) learn from the last 90 days of events.
        if let Err(error) = log_inbox_core::space::backfill_if_needed(&store, &profile.id, 90) {
            tracing::warn!(%error, "space backfill failed");
        }
        let snapshot = log_inbox_core::space::snapshot(&store, &profile.id)?;
        let activity =
            log_inbox_core::space::activity(&store, &profile.timezone, &snapshot, Utc::now())?;
        let name_of = |id: i64| {
            snapshot
                .nodes
                .iter()
                .find(|node| node.id == id)
                .map(|node| node.name.clone())
                .unwrap_or_default()
        };
        let aliases = log_inbox_core::space::alias_map(&snapshot);
        let nodes = snapshot
            .nodes
            .iter()
            .map(|node| {
                let ids = log_inbox_core::space::subtree(&snapshot, node.id);
                let rollup = activity.rollup(&ids);
                json!({
                    "id": node.id,
                    "parent_id": node.parent_id,
                    "kind": node.kind,
                    "name": node.name,
                    "is_new": node.is_new,
                    "origin": node.origin,
                    "has_body": node.has_body,
                    "old": rollup.last_activity.is_none() && rollup.minutes == 0 && !node.is_new,
                    "aliases": aliases.get(&node.id).cloned().unwrap_or_default(),
                    "last_activity": space_date(rollup.last_activity, &profile.timezone),
                    "minutes_this_week": rollup.minutes,
                    "reports": rollup.reports,
                })
            })
            .collect::<Vec<_>>();
        let fresh = log_inbox_core::space::fresh_products(&snapshot);
        let hints = log_inbox_core::space::variant_hints(&snapshot)
            .into_iter()
            .map(|(variant, target)| {
                json!({
                    "variant_id": variant, "variant_name": name_of(variant),
                    "target_id": target, "target_name": name_of(target),
                })
            })
            .collect::<Vec<_>>();
        let import = json!({
            "vault_connected": space_vault_connected(&workspace),
            "has_run": log_inbox_core::space::import_has_run(&store, &profile.id)?,
        });
        Ok(json!({"nodes": nodes, "variant_hints": hints, "fresh": fresh, "import": import}))
    })
    .await
    .map_err(|error| ApiError::internal(error.to_string()))?
    .map_err(|error| ApiError::internal(error.to_string()))?;
    Ok(Json(body))
}

#[derive(Debug, Deserialize)]
struct SpaceNodeQuery {
    /// `agents`: count only the pages grown from agents below this one.
    scope: Option<String>,
}

async fn refocus_space_node(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
    Query(query): Query<SpaceNodeQuery>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "logs:read", false)?;
    let profile = active_refocus_workspace(&state)?;
    let store = state.store.clone();
    let body = tokio::task::spawn_blocking(move || -> anyhow::Result<Option<Value>> {
        let snapshot = log_inbox_core::space::snapshot(&store, &profile.id)?;
        let Some(node) = snapshot.nodes.iter().find(|node| node.id == id) else {
            return Ok(None);
        };
        let activity = log_inbox_core::space::activity(
            &store,
            &profile.timezone,
            &snapshot,
            Utc::now(),
        )?;
        let ids = if query.scope.as_deref() == Some("agents") {
            snapshot
                .nodes
                .iter()
                .filter(|child| child.parent_id == Some(node.id) && !child.is_curated())
                .flat_map(|child| log_inbox_core::space::subtree(&snapshot, child.id))
                .collect()
        } else {
            log_inbox_core::space::subtree(&snapshot, node.id)
        };
        let rollup = activity.rollup(&ids);
        let (body_md, source_note_path) =
            log_inbox_core::space::node_note(&store, &profile.id, node.id)?;
        let children = snapshot
            .nodes
            .iter()
            .filter(|child| child.parent_id == Some(node.id))
            .map(|child| {
                json!({
                    "id": child.id, "name": child.name, "is_new": child.is_new, "kind": child.kind,
                    "origin": child.origin,
                    "minutes_this_week": activity.rollup(&log_inbox_core::space::subtree(&snapshot, child.id)).minutes,
                })
            })
            .collect::<Vec<_>>();
        let hint = log_inbox_core::space::variant_hints(&snapshot)
            .into_iter()
            .find(|(variant, _)| *variant == node.id)
            .and_then(|(_, target)| snapshot.nodes.iter().find(|n| n.id == target))
            .map(|target| json!({"target_id": target.id, "target_name": target.name}));
        let tidy = log_inbox_core::space::list_tidy(&store, &profile.id, 3, Some(node.id))?
            .into_iter()
            .map(space_tidy_json)
            .collect::<Vec<_>>();
        let linked_from = log_inbox_core::space::linked_from(&store, &profile.id, &snapshot, node.id)?
            .into_iter()
            .filter_map(|id| snapshot.nodes.iter().find(|n| n.id == id))
            .map(|n| json!({"id": n.id, "name": n.name}))
            .collect::<Vec<_>>();
        let updated_at = log_inbox_core::space::node_stamp(&store, &profile.id, node.id)?;
        let has_history = !log_inbox_core::space::history(&store, &profile.id, node.id, 1)?.is_empty();
        let recent = rollup
            .recent
            .iter()
            .map(|(at, outcome, repo)| {
                json!({"date": space_date(Some(*at), &profile.timezone), "outcome": outcome, "repo": repo})
            })
            .collect::<Vec<_>>();
        Ok(Some(json!({
            "node": {
                "id": node.id, "parent_id": node.parent_id, "kind": node.kind,
                "origin": node.origin, "updated_at": updated_at,
                "name": node.name, "is_new": node.is_new, "created_at": node.created_at,
                "parent_name": node.parent_id.and_then(|p| snapshot.nodes.iter().find(|n| n.id == p)).map(|p| p.name.clone()),
                "body_md": body_md, "source_note_path": source_note_path,
            },
            "last_activity": space_date(rollup.last_activity, &profile.timezone),
            "minutes_this_week": rollup.minutes,
            "summary": rollup.outcomes,
            "days": rollup.days.iter().map(|(date, minutes)| json!({"date": date.to_string(), "minutes": minutes})).collect::<Vec<_>>(),
            "repos": rollup.repos,
            "recent": recent,
            "linked_from": linked_from,
            "has_history": has_history,
            "children": children,
            "variant_hint": hint,
            "tidy": tidy,
        })))
    })
    .await
    .map_err(|error| ApiError::internal(error.to_string()))?
    .map_err(|error| ApiError::internal(error.to_string()))?;
    body.map(Json)
        .ok_or_else(|| ApiError::not_found("space node not found"))
}

/// The notes folder counts as connected when the mounted workspace holds at
/// least one of the default import folders.
fn space_vault_connected(workspace: &InspectedWorkspace) -> bool {
    let Ok(inspected) = InspectedWorkspace::inspect(workspace.canonical_root()) else {
        return false;
    };
    log_inbox_core::space::DEFAULT_IMPORT_ROOTS
        .iter()
        .any(|root| inspected.directory().is_dir(root))
}

async fn refocus_space_import(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "settings:write", true)?;
    let profile = active_refocus_workspace(&state)?;
    if !space_vault_connected(&state.workspace) {
        return Err(ApiError::conflict(
            "No notes folder is connected, so there is nothing to import.",
        )
        .with_code("vault_not_connected"));
    }
    let store = state.store.clone();
    let root = state.workspace.canonical_root().to_path_buf();
    let summary = tokio::task::spawn_blocking(move || {
        log_inbox_core::space::import_vault(&store, &profile.id, &root, &[])
    })
    .await
    .map_err(|error| ApiError::internal(error.to_string()))?
    .map_err(|error| {
        tracing::warn!(%error, "space import failed");
        space_write_error(error)
    })?;
    Ok(Json(summary.to_json()))
}

fn space_tidy_json(entry: log_inbox_core::space::TidyEntry) -> Value {
    json!({
        "id": entry.id, "action": entry.action, "node_id": entry.node_id,
        "text": entry.text, "created_at": entry.created_at, "undone": entry.undone,
    })
}

#[derive(Debug, Deserialize)]
struct SpaceTidyRequest {
    action: String,
    node_id: i64,
    /// rename
    name: Option<String>,
    /// merge
    target_id: Option<i64>,
    /// move; `null` moves a feature to the top level
    parent_id: Option<i64>,
    /// learn_path
    repo: Option<String>,
    path_prefix: Option<String>,
    /// remove: the owner called it agent noise
    #[serde(default)]
    ignore: bool,
}

async fn refocus_space_removed(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "logs:read", false)?;
    let profile = active_refocus_workspace(&state)?;
    let store = state.store.clone();
    let (removed, previous) = tokio::task::spawn_blocking(move || {
        let removed = log_inbox_core::space::list_removed(&store, &profile.id)?;
        let previous = log_inbox_core::space::latest_snapshot(&store, &profile.id)?;
        anyhow::Ok((removed, previous))
    })
    .await
    .map_err(|error| ApiError::internal(error.to_string()))?
    .map_err(|error| ApiError::internal(error.to_string()))?;
    let snapshot = previous.map(|s| {
        json!({
            "id": s.id, "created_at": s.created_at, "expires_at": s.expires_at,
            "pages_rebuilt": s.pages_rebuilt, "written_pages": s.written_pages,
            "events": s.events,
        })
    });
    let removed = removed
        .into_iter()
        .map(|page| {
            json!({
                "tidy_id": page.tidy_id, "node_id": page.node_id, "name": page.name,
                "kind": page.kind, "removed_at": page.removed_at, "ignored": page.ignored,
                "has_text": page.has_text, "pages": page.pages,
            })
        })
        .collect::<Vec<_>>();
    Ok(Json(json!({"removed": removed, "snapshot": snapshot})))
}

#[derive(Debug, Deserialize)]
struct SpaceStartOverQuery {
    #[serde(default = "default_true")]
    keep_written: bool,
    #[serde(default = "default_true")]
    keep_merges: bool,
}

fn start_over_counts_json(c: &log_inbox_core::space::StartOverCounts) -> Value {
    json!({
        "pages_to_rebuild": c.pages_to_rebuild, "events": c.events,
        "written_pages": c.written_pages, "merges": c.merges,
    })
}

async fn refocus_space_start_over_preview(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::extract::Query(q): axum::extract::Query<SpaceStartOverQuery>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "logs:read", false)?;
    let profile = active_refocus_workspace(&state)?;
    let store = state.store.clone();
    let counts = tokio::task::spawn_blocking(move || {
        log_inbox_core::space::start_over_preview(
            &store,
            &profile.id,
            q.keep_written,
            q.keep_merges,
        )
    })
    .await
    .map_err(|error| ApiError::internal(error.to_string()))?
    .map_err(space_write_error)?;
    Ok(Json(start_over_counts_json(&counts)))
}

async fn refocus_space_start_over(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<SpaceStartOverQuery>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "settings:write", true)?;
    let profile = active_refocus_workspace(&state)?;
    let store = state.store.clone();
    let result = tokio::task::spawn_blocking(move || {
        log_inbox_core::space::start_over(
            &store,
            &profile.id,
            input.keep_written,
            input.keep_merges,
        )
    })
    .await
    .map_err(|error| ApiError::internal(error.to_string()))?
    .map_err(space_write_error)?;
    let mut body = start_over_counts_json(&result.counts);
    body["snapshot_id"] = json!(result.snapshot_id);
    body["pages_created"] = json!(result.pages_created);
    body["written_hidden"] = json!(result.written_hidden);
    Ok(Json(body))
}

async fn refocus_space_snapshot_restore(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "settings:write", true)?;
    let profile = active_refocus_workspace(&state)?;
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        log_inbox_core::space::restore_snapshot(&store, &profile.id, id)
    })
    .await
    .map_err(|error| ApiError::internal(error.to_string()))?
    .map_err(space_write_error)?;
    Ok(Json(json!({"restored": id})))
}

fn delete_counts_json(c: &log_inbox_core::space::DeleteCounts) -> Value {
    json!({"reports": c.reports, "pages": c.pages, "kept_pages": c.kept_pages})
}

async fn refocus_space_delete_preview(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "logs:read", false)?;
    let profile = active_refocus_workspace(&state)?;
    let store = state.store.clone();
    let counts = tokio::task::spawn_blocking(move || {
        log_inbox_core::space::delete_for_good_preview(&store, &profile.id, id)
    })
    .await
    .map_err(|error| ApiError::internal(error.to_string()))?
    .map_err(space_write_error)?;
    Ok(Json(delete_counts_json(&counts)))
}

async fn refocus_space_delete(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "settings:write", true)?;
    let profile = active_refocus_workspace(&state)?;
    let store = state.store.clone();
    let (counts, parent_id) = tokio::task::spawn_blocking(move || {
        let parent = log_inbox_core::space::snapshot(&store, &profile.id)?
            .nodes
            .iter()
            .find(|n| n.id == id)
            .and_then(|n| n.parent_id);
        let (counts, _) = log_inbox_core::space::delete_for_good(&store, &profile.id, id)?;
        anyhow::Ok((counts, parent))
    })
    .await
    .map_err(|error| ApiError::internal(error.to_string()))?
    .map_err(space_write_error)?;
    let mut body = delete_counts_json(&counts);
    body["parent_id"] = json!(parent_id);
    Ok(Json(body))
}

async fn refocus_space_tidy(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<SpaceTidyRequest>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "settings:write", true)?;
    let profile = active_refocus_workspace(&state)?;
    let store = state.store.clone();
    let tidy_id = tokio::task::spawn_blocking(move || -> anyhow::Result<i64> {
        use log_inbox_core::space;
        match input.action.as_str() {
            "rename" => space::rename(
                &store,
                &profile.id,
                input.node_id,
                input.name.as_deref().unwrap_or_default(),
            ),
            "merge" => space::merge(
                &store,
                &profile.id,
                input.node_id,
                input
                    .target_id
                    .ok_or_else(|| anyhow::anyhow!("target_id is required"))?,
            ),
            "move" => space::move_node(&store, &profile.id, input.node_id, input.parent_id),
            "fold" => space::fold(&store, &profile.id, input.node_id),
            "remove" => space::remove_node(&store, &profile.id, input.node_id, input.ignore),
            "learn_path" => space::learn_path(
                &store,
                &profile.id,
                input.node_id,
                input.repo.as_deref().unwrap_or_default(),
                input.path_prefix.as_deref().unwrap_or_default(),
            ),
            other => anyhow::bail!("unknown tidy action {other}"),
        }
    })
    .await
    .map_err(|error| ApiError::internal(error.to_string()))?
    .map_err(space_write_error)?;
    Ok(Json(json!({"tidy_id": tidy_id})))
}

async fn refocus_space_tidy_undo(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(tidy_id): AxumPath<i64>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "settings:write", true)?;
    let profile = active_refocus_workspace(&state)?;
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        let known = log_inbox_core::space::list_tidy(&store, &profile.id, usize::MAX, None)?;
        anyhow::ensure!(
            known.iter().any(|entry| entry.id == tidy_id),
            "tidy {tidy_id} not found"
        );
        log_inbox_core::space::undo(&store, tidy_id)
    })
    .await
    .map_err(|error| ApiError::internal(error.to_string()))?
    .map_err(space_write_error)?;
    Ok(Json(json!({"undone": tidy_id})))
}

/// Plain-language errors for Space writes: conflicts become 409, database
/// failures never reach the page as raw text.
fn space_write_error(error: anyhow::Error) -> ApiError {
    if let Some(message) = log_inbox_core::space::conflict_message(&error) {
        return ApiError::conflict(message);
    }
    if log_inbox_core::space::is_database_error(&error) {
        tracing::warn!(%error, "space write failed");
        return ApiError::conflict("Another item here is already called that.");
    }
    ApiError::bad_request(error.to_string())
}

#[derive(Debug, Deserialize)]
struct SpaceDismissRequest {
    variant_id: i64,
    target_id: i64,
}

async fn refocus_space_dismiss_hint(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<SpaceDismissRequest>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "settings:write", true)?;
    let profile = active_refocus_workspace(&state)?;
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        log_inbox_core::space::dismiss_hint(&store, &profile.id, input.variant_id, input.target_id)
    })
    .await
    .map_err(|error| ApiError::internal(error.to_string()))?
    .map_err(space_write_error)?;
    Ok(Json(json!({"dismissed": true})))
}

#[derive(Debug, Deserialize)]
struct SpaceTidyQuery {
    limit: Option<usize>,
}

async fn refocus_space_tidy_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<SpaceTidyQuery>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "logs:read", false)?;
    let profile = active_refocus_workspace(&state)?;
    let entries = log_inbox_core::space::list_tidy(
        &state.store,
        &profile.id,
        query.limit.unwrap_or(10).clamp(1, 100),
        None,
    )
    .map_err(|error| ApiError::internal(error.to_string()))?;
    Ok(Json(json!({
        "tidy": entries.into_iter().map(space_tidy_json).collect::<Vec<_>>()
    })))
}

async fn refocus_space_suggestions(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "logs:read", false)?;
    let profile = active_refocus_workspace(&state)?;
    let store = state.store.clone();
    let body = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
        let snapshot = log_inbox_core::space::snapshot(&store, &profile.id)?;
        let name_of = |id: i64| {
            snapshot
                .nodes
                .iter()
                .find(|node| node.id == id)
                .map(|node| node.name.clone())
                .unwrap_or_default()
        };
        let list = log_inbox_core::space::suggestions(&snapshot)
            .into_iter()
            .map(|s| {
                json!({
                    "kind": s.kind,
                    "src_id": s.src, "src_name": name_of(s.src),
                    "dst_id": s.dst, "dst_name": name_of(s.dst),
                })
            })
            .collect::<Vec<_>>();
        Ok(json!({"suggestions": list}))
    })
    .await
    .map_err(|error| ApiError::internal(error.to_string()))?
    .map_err(|error| ApiError::internal(error.to_string()))?;
    Ok(Json(body))
}

#[derive(Debug, Deserialize)]
struct SpaceCreateRequest {
    parent_id: Option<i64>,
    name: Option<String>,
}

async fn refocus_space_create(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<SpaceCreateRequest>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "settings:write", true)?;
    let profile = active_refocus_workspace(&state)?;
    let store = state.store.clone();
    let (id, name, tidy_id) = tokio::task::spawn_blocking(move || {
        log_inbox_core::space::create_note(
            &store,
            &profile.id,
            input.parent_id,
            input.name.as_deref().unwrap_or_default(),
        )
    })
    .await
    .map_err(|error| ApiError::internal(error.to_string()))?
    .map_err(space_write_error)?;
    Ok(Json(json!({"id": id, "name": name, "tidy_id": tidy_id})))
}

#[derive(Debug, Deserialize)]
struct SpaceBodyRequest {
    body_md: String,
    base_updated_at: String,
    /// `unsaved copy` or `other version`: keep the text as a history entry and leave the page as
    /// it is (used when the page changed elsewhere and the owner takes theirs).
    reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct SpaceRestoreRequest {
    base_updated_at: Option<String>,
}

fn space_saved_json(saved: &log_inbox_core::space::BodySaved) -> Value {
    json!({
        "updated_at": saved.updated_at, "changed": saved.changed,
        "converted": saved.converted, "tidy_id": saved.tidy_id,
    })
}

async fn refocus_space_save_body(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
    Json(input): Json<SpaceBodyRequest>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "settings:write", true)?;
    let profile = active_refocus_workspace(&state)?;
    let store = state.store.clone();
    let saved = tokio::task::spawn_blocking(move || {
        if let Some(reason) = input
            .reason
            .as_deref()
            .filter(|r| matches!(*r, "unsaved copy" | "other version"))
        {
            log_inbox_core::space::keep_copy(&store, &profile.id, id, &input.body_md, reason)?;
            return Ok(log_inbox_core::space::BodySaved {
                updated_at: log_inbox_core::space::node_stamp(&store, &profile.id, id)?,
                changed: false,
                converted: false,
                tidy_id: None,
            });
        }
        log_inbox_core::space::save_body(
            &store,
            &profile.id,
            id,
            &input.body_md,
            &input.base_updated_at,
        )
    })
    .await
    .map_err(|error| ApiError::internal(error.to_string()))?
    .map_err(space_write_error)?;
    Ok(Json(space_saved_json(&saved)))
}

#[derive(Debug, Deserialize)]
struct SpaceHistoryQuery {
    limit: Option<usize>,
}

async fn refocus_space_history(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
    Query(query): Query<SpaceHistoryQuery>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "logs:read", false)?;
    let profile = active_refocus_workspace(&state)?;
    let store = state.store.clone();
    let limit = query.limit.unwrap_or(3).clamp(1, 30);
    let entries = tokio::task::spawn_blocking(move || {
        log_inbox_core::space::history(&store, &profile.id, id, limit)
    })
    .await
    .map_err(|error| ApiError::internal(error.to_string()))?
    .map_err(|_| ApiError::not_found("space node not found"))?;
    Ok(Json(json!({
        "history": entries.into_iter().map(|r| json!({
            "id": r.id, "created_at": r.created_at, "reason": r.reason,
            "chars": r.chars, "preview": r.preview,
        })).collect::<Vec<_>>()
    })))
}

async fn refocus_space_restore(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath((id, revision)): AxumPath<(i64, i64)>,
    input: Option<Json<SpaceRestoreRequest>>,
) -> Result<Json<Value>, ApiError> {
    let base = input.and_then(|Json(i)| i.base_updated_at);
    authorize_refocus(&state, &headers, "settings:write", true)?;
    let profile = active_refocus_workspace(&state)?;
    let store = state.store.clone();
    let (body, saved) = tokio::task::spawn_blocking(move || {
        log_inbox_core::space::restore_revision(&store, &profile.id, id, revision, base.as_deref())
    })
    .await
    .map_err(|error| ApiError::internal(error.to_string()))?
    .map_err(space_write_error)?;
    let mut out = space_saved_json(&saved);
    out["body_md"] = json!(body);
    Ok(Json(out))
}

async fn space_page() -> Response {
    (
        [(header::CACHE_CONTROL, "no-cache")],
        Html(include_str!("../assets/space.html")),
    )
        .into_response()
}

fn metadata_has_value(metadata: &serde_json::Map<String, Value>, field: &str) -> bool {
    metadata.get(field).is_some_and(|value| match value {
        Value::Null => false,
        Value::String(value) => !value.trim().is_empty(),
        Value::Array(values) => !values.is_empty(),
        Value::Object(values) => !values.is_empty(),
        _ => true,
    })
}

async fn refocus_save_agent_guidance(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<AgentGuidanceRequest>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "settings:write", true)?;
    let profile = active_refocus_workspace(&state)?;
    let fields = state
        .store
        .save_agent_metadata_fields(&profile.id, &input.fields)
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    Ok(Json(
        json!({"fields": fields, "snippet": agent_guidance_snippet(&fields)}),
    ))
}

fn agent_guidance_snippet(fields: &[String]) -> String {
    let fields = fields
        .iter()
        .map(|field| format!("`{field}`"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "## Log Inbox activity metadata\n\nCorrelate meaningful work with stable `task_id` and `session_id`; send ordered lifecycle events using `sequence`, `event_type`, and `status`. Include these recommended fields when known: {fields}. Omit unknown values rather than guessing. Keep the human-readable outcome in `message`; never send secrets, raw logs, or personal data.\n"
    )
}

async fn refocus_save_evidence_metadata(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath((date, event_id)): AxumPath<(String, String)>,
    Json(input): Json<EvidenceMetadataOverrideRequest>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "review:write", true)?;
    let date = NaiveDate::parse_from_str(&date, "%Y-%m-%d")
        .map_err(|_| ApiError::bad_request("Invalid date"))?;
    let profile = active_refocus_workspace(&state)?;
    let day = state
        .store
        .daily_day(&profile.id, date)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let window =
        effective_daily_window(date, &profile, day.as_ref()).map_err(ApiError::bad_request)?;
    let events = state
        .store
        .get_events_between(window.start_utc, window.end_utc, DAILY_EVIDENCE_LIMIT)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let event = events
        .events
        .iter()
        .find(|event| event.id == event_id)
        .ok_or_else(|| ApiError::not_found("This activity is no longer available on this day"))?;
    let scope = if let Some(task) = event
        .metadata
        .get("task_id")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        format!("task:{task}")
    } else if let Some(session) = event
        .metadata
        .get("session_id")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        format!("session:{session}")
    } else {
        format!("event:{}", event.id)
    };
    let matched_count = events
        .events
        .iter()
        .filter(|candidate| {
            if scope.starts_with("task:") {
                candidate
                    .metadata
                    .get("task_id")
                    .and_then(Value::as_str)
                    .is_some_and(|v| format!("task:{v}") == scope)
            } else if scope.starts_with("session:") {
                candidate
                    .metadata
                    .get("session_id")
                    .and_then(Value::as_str)
                    .is_some_and(|v| format!("session:{v}") == scope)
            } else {
                candidate.id == event.id
            }
        })
        .count();
    let corrected_value = if ["modules", "changed_paths", "canonical_note_candidates"]
        .contains(&input.field.as_str())
    {
        json!(
            input
                .value
                .split(',')
                .map(str::trim)
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
        )
    } else {
        json!(input.value)
    };
    state
        .store
        .save_event_metadata_override(&profile.id, &event_id, &input.field, corrected_value)
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    Ok(Json(
        json!({"scope":scope,"matched_events":matched_count,"field":input.field,"saved":true}),
    ))
}

async fn refocus_remove_evidence_metadata(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath((date, event_id)): AxumPath<(String, String)>,
    Json(input): Json<RemoveEvidenceMetadataOverrideRequest>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "review:write", true)?;
    let date = NaiveDate::parse_from_str(&date, "%Y-%m-%d")
        .map_err(|_| ApiError::bad_request("Invalid date"))?;
    let profile = active_refocus_workspace(&state)?;
    let day = state
        .store
        .daily_day(&profile.id, date)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let window =
        effective_daily_window(date, &profile, day.as_ref()).map_err(ApiError::bad_request)?;
    let events = state
        .store
        .get_events_between(window.start_utc, window.end_utc, DAILY_EVIDENCE_LIMIT)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    if !events.events.iter().any(|event| event.id == event_id) {
        return Err(ApiError::not_found(
            "This activity is no longer available on this day",
        ));
    }
    let removed = state
        .store
        .remove_event_metadata_override(&profile.id, &event_id, &input.field)
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    Ok(Json(json!({"removed":removed})))
}

async fn refocus_knowledge_collections(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "knowledge:read", false)?;
    let profile = active_refocus_workspace(&state)?;
    let collections = state
        .store
        .list_knowledge_collections(&profile.id)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    Ok(Json(json!({
        "workspace_id": profile.id,
        "collections": collections,
        "count": collections.len(),
        "limit": 8
    })))
}

async fn refocus_preview_knowledge_collection(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<KnowledgeCollectionDraft>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "knowledge:read", true)?;
    let preview = preview_knowledge_collection(&state, input)?;
    Ok(Json(preview.as_json(false)))
}

async fn refocus_create_knowledge_collection(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<SaveKnowledgeCollectionRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    authorize_refocus(&state, &headers, "settings:write", true)?;
    if input.expected_updated_at.is_some() {
        return Err(ApiError::bad_request(
            "a new Knowledge collection cannot have an expected timestamp",
        ));
    }
    let preview = preview_knowledge_collection(&state, input.collection)?;
    if preview.preview_digest != input.preview_digest {
        return Err(ApiError::conflict(
            "Knowledge collection differs from the reviewed preview",
        ));
    }
    let collection = state
        .store
        .save_knowledge_collection(
            None,
            &preview.workspace_id,
            &preview.collection.label,
            &preview.collection.purpose,
            &preview.collection.roots,
            &preview.collection.exclusions,
            preview.collection.enabled,
            None,
        )
        .map_err(|error| ApiError::conflict(error.to_string()))?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "collection": collection, "changes_saved": true })),
    ))
}

async fn refocus_update_knowledge_collection(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(input): Json<SaveKnowledgeCollectionRequest>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "settings:write", true)?;
    let expected_updated_at = input.expected_updated_at.ok_or_else(|| {
        ApiError::bad_request("Knowledge collection update requires its expected timestamp")
    })?;
    let preview = preview_knowledge_collection(&state, input.collection)?;
    if preview.preview_digest != input.preview_digest {
        return Err(ApiError::conflict(
            "Knowledge collection differs from the reviewed preview",
        ));
    }
    let collection = state
        .store
        .save_knowledge_collection(
            Some(&id),
            &preview.workspace_id,
            &preview.collection.label,
            &preview.collection.purpose,
            &preview.collection.roots,
            &preview.collection.exclusions,
            preview.collection.enabled,
            Some(expected_updated_at),
        )
        .map_err(|error| ApiError::conflict(error.to_string()))?;
    Ok(Json(
        json!({ "collection": collection, "changes_saved": true }),
    ))
}

async fn refocus_delete_knowledge_collection(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(input): Json<DeleteKnowledgeCollectionRequest>,
) -> Result<StatusCode, ApiError> {
    authorize_refocus(&state, &headers, "settings:write", true)?;
    let profile = active_refocus_workspace(&state)?;
    state
        .store
        .delete_knowledge_collection(&id, &profile.id, input.expected_updated_at)
        .map_err(|error| ApiError::conflict(error.to_string()))?;
    Ok(StatusCode::NO_CONTENT)
}

async fn refocus_knowledge_folders(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(input): Query<KnowledgeFolderQuery>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "knowledge:read", false)?;
    let (_, workspace) = active_refocus_context(&state)?;
    let query = input.query.trim();
    if !(2..=100).contains(&query.len()) {
        return Err(ApiError::bad_request(
            "folder search requires 2-100 characters",
        ));
    }
    let limit = input.limit.unwrap_or(20);
    if !(1..=20).contains(&limit) {
        return Err(ApiError::bad_request(
            "folder search limit must be between 1 and 20",
        ));
    }
    let query = query.to_lowercase();
    let folders = workspace
        .list_markdown_folders(10_000)
        .map_err(|error| ApiError::unprocessable(error.to_string()))?
        .into_iter()
        .filter(|folder| {
            folder.path.to_lowercase().contains(&query)
                || (folder.path == "." && "workspace root".contains(&query))
        })
        .take(limit)
        .map(|folder| folder.path)
        .collect::<Vec<_>>();
    Ok(Json(json!({ "folders": folders, "limit": limit })))
}

async fn refocus_knowledge_review(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(input): Query<KnowledgeReviewQuery>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "knowledge:read", false)?;
    authorize_refocus(&state, &headers, "logs:read", false)?;
    let (profile, workspace) = active_refocus_context(&state)?;
    let limit = input.limit.unwrap_or(50);
    if !(1..=100).contains(&limit) {
        return Err(ApiError::bad_request(
            "Knowledge review limit must be between 1 and 100",
        ));
    }
    let collections = state
        .store
        .list_knowledge_collections(&profile.id)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let mappings = state
        .store
        .list_context_mappings(&profile.id)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let ignored = state
        .store
        .list_ignored_context_identities(&profile.id)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let evidence = state
        .store
        .query_logs(LogQuery {
            source: None,
            since: None,
            level: None,
            query: None,
            limit: Some(500),
        })
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let resolution =
        knowledge::resolve_knowledge(&workspace, &collections, &mappings, &evidence.events);
    let (review_status, unresolved, diagnostics) = match resolution.as_ref() {
        Ok(resolution) => (
            "ready",
            knowledge::curate_unresolved_identities(
                &evidence.events,
                &mappings,
                &ignored,
                resolution.as_ref(),
                limit,
            ),
            resolution
                .as_ref()
                .and_then(|resolution| resolution.snapshot_payload.get("diagnostics"))
                .map(public_knowledge_diagnostics)
                .unwrap_or_else(|| json!({})),
        ),
        Err(error) => (
            "unavailable",
            knowledge::UnresolvedIdentityReview {
                identities: Vec::new(),
                total_count: 0,
                truncated: false,
            },
            json!({
                "resolution_failed": true,
                "resolution_error_code": public_knowledge_resolution_error_code(error),
                "resolution_message": reference_resolution_message(error),
            }),
        ),
    };
    let mappings = mappings
        .into_iter()
        .map(|mapping| {
            let target_status = if !mapping.enabled {
                "paused"
            } else if workspace
                .resolve_markdown_path(
                    Path::new(&mapping.canonical_note_path),
                    MarkdownPathMode::ExistingFile,
                )
                .is_ok()
            {
                "ready"
            } else {
                "target_missing"
            };
            json!({"mapping": public_context_mapping(&mapping), "target_status": target_status})
        })
        .collect::<Vec<_>>();
    let ignored = ignored
        .iter()
        .map(public_ignored_context_identity)
        .collect::<Vec<_>>();
    Ok(Json(json!({
        "workspace_id": profile.id,
        "review_status": review_status,
        "unresolved": unresolved,
        "mappings": mappings,
        "ignored": ignored,
        "diagnostics": diagnostics,
        "evidence": {
            "considered_count": evidence.events.len(),
            "limit": evidence.limit,
            "truncated": evidence.truncated,
        }
    })))
}

fn public_knowledge_resolution_error_code(error: &str) -> &'static str {
    if error.contains("not available in the selected reference collections")
        || error.contains("matching reference mapping points to an unavailable note")
    {
        "mapping_outside_collections"
    } else if error.contains("catalog exceeds") {
        "catalog_limit"
    } else {
        "resolver_error"
    }
}

fn reference_resolution_message(error: &str) -> String {
    if let Some((note_path, _)) = error
        .strip_prefix("Mapped reference note ")
        .and_then(|rest| rest.split_once(" is not available in the selected reference collections"))
    {
        return format!(
            "Reference note ‘{note_path}’ is outside your enabled reference folders. Add its folder to an enabled collection, or pause/remove its saved link in Reference notes. Your activity and notes are preserved."
        );
    }
    if error.contains("matching reference mapping points to an unavailable note") {
        return "A saved reference link points to an unavailable note. Update or pause/remove that link in Reference notes, or retry without reference notes. Your activity and notes are preserved.".to_owned();
    }
    "Reference notes could not be prepared. Review saved links and source folders in Reference notes, or retry without reference notes. Your activity and notes are preserved.".to_owned()
}

fn public_context_mapping(mapping: &ContextMapping) -> Value {
    json!({
        "id": mapping.id,
        "selectors": mapping.selectors,
        "canonical_note_path": mapping.canonical_note_path,
        "enabled": mapping.enabled,
        "created_at": mapping.created_at,
        "updated_at": mapping.updated_at,
        "imported": mapping.source_identity.is_some(),
    })
}

fn public_ignored_context_identity(identity: &IgnoredContextIdentity) -> Value {
    json!({
        "id": identity.id,
        "field": identity.field,
        "value": identity.value,
        "normalized_value": identity.normalized_value,
        "created_at": identity.created_at,
        "imported": identity.source_identity.is_some(),
    })
}

fn public_knowledge_diagnostics(diagnostics: &Value) -> Value {
    let count = |field: &str| {
        diagnostics
            .get(field)
            .and_then(Value::as_u64)
            .unwrap_or_default()
    };
    json!({
        "missing_root_count": diagnostics.get("missing_roots").and_then(Value::as_array).map(Vec::len).unwrap_or_default(),
        "oversized_note_count": count("oversized_note_count"),
        "unreadable_note_count": count("unreadable_note_count"),
        "invalid_note_count": count("invalid_note_count"),
        "invalid_mapping_count": count("invalid_mapping_count"),
        "ambiguous_group_count": count("ambiguous_group_count"),
    })
}

async fn refocus_knowledge_notes(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(input): Query<KnowledgeNoteQuery>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "knowledge:read", false)?;
    let (profile, workspace) = active_refocus_context(&state)?;
    let query = input.query.trim();
    if !(2..=100).contains(&query.len()) {
        return Err(ApiError::bad_request(
            "note search requires 2-100 characters",
        ));
    }
    let limit = input.limit.unwrap_or(20);
    if !(1..=20).contains(&limit) {
        return Err(ApiError::bad_request(
            "note search limit must be between 1 and 20",
        ));
    }
    let collections = state
        .store
        .list_knowledge_collections(&profile.id)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let notes = knowledge::search_note_options(&workspace, &collections, query, limit)
        .map_err(|_| ApiError::unprocessable("Knowledge notes could not be searched"))?;
    Ok(Json(json!({"notes": notes, "limit": limit})))
}

fn reviewed_mapping_target(
    state: &AppState,
    draft: &ContextMappingDraft,
) -> Result<(WorkspaceProfile, String, String), ApiError> {
    let (profile, workspace) = active_refocus_context(state)?;
    let collections = state
        .store
        .list_knowledge_collections(&profile.id)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let target = draft.canonical_note_path.trim();
    let note = knowledge::find_note_option(&workspace, &collections, target)
        .map_err(|_| ApiError::unprocessable("Knowledge note could not be validated"))?
        .ok_or_else(|| {
            ApiError::conflict("Choose an existing note from an enabled Knowledge collection")
        })?;
    Ok((profile, draft.field.trim().to_lowercase(), note.path))
}

async fn refocus_create_context_mapping(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<SaveContextMappingRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    authorize_refocus(&state, &headers, "settings:write", true)?;
    if input.expected_updated_at.is_some() {
        return Err(ApiError::bad_request(
            "a new Knowledge link cannot have an expected timestamp",
        ));
    }
    let (profile, field, canonical_note_path) = reviewed_mapping_target(&state, &input.mapping)?;
    let _guard = state
        .knowledge_write_lock
        .lock()
        .map_err(|_| ApiError::internal("Knowledge write lock is unavailable"))?;
    ensure_unique_context_mapping(&state, &profile.id, &field, &input.mapping.value, None)?;
    let mapping = state
        .store
        .save_context_mapping(&ContextMapping {
            id: String::new(),
            workspace_id: profile.id,
            selectors: vec![LinkSelector {
                field,
                operator: "exact".to_owned(),
                value: input.mapping.value,
            }],
            canonical_note_path,
            enabled: input.mapping.enabled,
            source_identity: None,
            source_digest: None,
            created_at: DateTime::<Utc>::UNIX_EPOCH,
            updated_at: DateTime::<Utc>::UNIX_EPOCH,
        })
        .map_err(context_mapping_create_error)?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"mapping": mapping, "affects_new_candidates_only": true})),
    ))
}

async fn refocus_update_context_mapping(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(input): Json<SaveContextMappingRequest>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "settings:write", true)?;
    let expected = input.expected_updated_at.ok_or_else(|| {
        ApiError::bad_request("Knowledge link update requires its expected timestamp")
    })?;
    let (profile, field, canonical_note_path) = reviewed_mapping_target(&state, &input.mapping)?;
    let _guard = state
        .knowledge_write_lock
        .lock()
        .map_err(|_| ApiError::internal("Knowledge write lock is unavailable"))?;
    ensure_unique_context_mapping(&state, &profile.id, &field, &input.mapping.value, Some(&id))?;
    let mapping = state
        .store
        .update_context_mapping(
            &id,
            &profile.id,
            &[LinkSelector {
                field,
                operator: "exact".to_owned(),
                value: input.mapping.value,
            }],
            &canonical_note_path,
            input.mapping.enabled,
            expected,
        )
        .map_err(context_mapping_update_error)?;
    Ok(Json(
        json!({"mapping": mapping, "affects_new_candidates_only": true}),
    ))
}

fn context_mapping_create_error(error: anyhow::Error) -> ApiError {
    let message = error.to_string();
    if message.contains("UNIQUE constraint failed") {
        ApiError::conflict("This name already has a saved canonical link")
    } else {
        ApiError::bad_request(message)
    }
}

fn ensure_unique_context_mapping(
    state: &AppState,
    workspace_id: &str,
    field: &str,
    value: &str,
    except_id: Option<&str>,
) -> Result<(), ApiError> {
    let normalized = value.trim().to_lowercase();
    let duplicate = state
        .store
        .list_context_mappings(workspace_id)
        .map_err(|error| ApiError::internal(error.to_string()))?
        .into_iter()
        .filter(|mapping| except_id != Some(mapping.id.as_str()))
        .any(|mapping| {
            mapping.selectors.len() == 1
                && mapping.selectors[0].field == field
                && mapping.selectors[0].operator == "exact"
                && mapping.selectors[0].value.trim().to_lowercase() == normalized
        });
    if duplicate {
        Err(ApiError::conflict(
            "This name already has a saved canonical link",
        ))
    } else {
        Ok(())
    }
}

fn context_mapping_update_error(error: anyhow::Error) -> ApiError {
    let message = error.to_string();
    if message.contains("changed") || message.contains("UNIQUE constraint failed") {
        ApiError::conflict("This Knowledge link changed or conflicts with another saved link")
    } else {
        ApiError::bad_request(message)
    }
}

async fn refocus_delete_context_mapping(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(input): Json<DeleteContextMappingRequest>,
) -> Result<StatusCode, ApiError> {
    authorize_refocus(&state, &headers, "settings:write", true)?;
    let profile = active_refocus_workspace(&state)?;
    state
        .store
        .delete_context_mapping(&id, &profile.id, input.expected_updated_at)
        .map_err(|error| ApiError::conflict(error.to_string()))?;
    Ok(StatusCode::NO_CONTENT)
}

async fn refocus_ignore_context_identity(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<IgnoreContextIdentityRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    authorize_refocus(&state, &headers, "settings:write", true)?;
    let profile = active_refocus_workspace(&state)?;
    let field = input.field.trim().to_lowercase();
    let value = input.value.trim().to_owned();
    let identity = state
        .store
        .save_ignored_context_identity(&IgnoredContextIdentity {
            id: String::new(),
            workspace_id: profile.id,
            field,
            normalized_value: value.to_lowercase(),
            value,
            source_identity: None,
            source_digest: None,
            created_at: DateTime::<Utc>::UNIX_EPOCH,
        })
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    Ok((StatusCode::CREATED, Json(json!({"ignored": identity}))))
}

async fn refocus_reopen_context_identity(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<StatusCode, ApiError> {
    authorize_refocus(&state, &headers, "settings:write", true)?;
    let profile = active_refocus_workspace(&state)?;
    state
        .store
        .delete_ignored_context_identity(&id, &profile.id)
        .map_err(|error| ApiError::conflict(error.to_string()))?;
    Ok(StatusCode::NO_CONTENT)
}

struct KnowledgeCollectionPreviewMaterial {
    workspace_id: String,
    collection: KnowledgeCollectionDraft,
    matched_note_count: usize,
    eligible_note_count: usize,
    oversized_note_count: usize,
    total_bytes: u64,
    missing_roots: Vec<String>,
    preview_digest: String,
}

impl KnowledgeCollectionPreviewMaterial {
    fn as_json(&self, changes_saved: bool) -> Value {
        json!({
            "collection": self.collection,
            "matched_note_count": self.matched_note_count,
            "eligible_note_count": self.eligible_note_count,
            "oversized_note_count": self.oversized_note_count,
            "total_bytes": self.total_bytes,
            "missing_roots": self.missing_roots,
            "preview_digest": self.preview_digest,
            "changes_saved": changes_saved
        })
    }
}

fn preview_knowledge_collection(
    state: &AppState,
    input: KnowledgeCollectionDraft,
) -> Result<KnowledgeCollectionPreviewMaterial, ApiError> {
    let (profile, workspace) = active_refocus_context(state)?;
    let label = input.label.trim().to_owned();
    let purpose = input.purpose.trim().to_owned();
    if label.is_empty() || label.len() > 100 {
        return Err(ApiError::bad_request(
            "Knowledge collection label must contain 1-100 bytes",
        ));
    }
    if purpose.is_empty() || purpose.len() > 1000 {
        return Err(ApiError::bad_request(
            "Knowledge collection purpose must contain 1-1000 bytes",
        ));
    }
    let (roots, exclusions) = normalize_knowledge_collection_paths(&input.roots, &input.exclusions)
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    let collection = KnowledgeCollectionDraft {
        label,
        purpose,
        roots,
        exclusions,
        enabled: input.enabled,
    };
    let selection = workspace
        .preview_markdown_sources(&collection.roots, &collection.exclusions, 2_000)
        .map_err(|error| ApiError::unprocessable(error.to_string()))?;
    let total_bytes = selection.sources.iter().try_fold(0_u64, |total, source| {
        total
            .checked_add(source.byte_len)
            .ok_or_else(|| ApiError::unprocessable("Knowledge collection size overflow"))
    })?;
    let oversized_note_count = selection
        .sources
        .iter()
        .filter(|source| source.byte_len > 1024 * 1024)
        .count();
    let eligible_note_count = selection.sources.len() - oversized_note_count;
    let digest_input = json!({
        "root_binding": workspace.root_binding(),
        "collection": collection,
    });
    let preview_digest = format!(
        "{:x}",
        Sha256::digest(
            serde_json::to_vec(&digest_input)
                .map_err(|error| ApiError::internal(error.to_string()))?
        )
    );
    Ok(KnowledgeCollectionPreviewMaterial {
        workspace_id: profile.id,
        collection,
        matched_note_count: selection.sources.len(),
        eligible_note_count,
        oversized_note_count,
        total_bytes,
        missing_roots: selection.missing_roots,
        preview_digest,
    })
}

async fn refocus_cutover_report(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<migration::CutoverReport>, ApiError> {
    authorize_refocus(&state, &headers, "logs:read", false)?;
    let (profile, workspace) = active_refocus_context(&state)?;
    migration::inventory_cutover(
        &state.store,
        &profile,
        &workspace,
        state.legacy_proposal_dir.as_deref(),
        &state.legacy_support_files,
    )
    .map(Json)
    .map_err(|error| ApiError::internal(error.to_string()))
}

async fn refocus_commit_cutover(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<migration::CutoverCommitRequest>,
) -> Result<Json<migration::CutoverCommitResult>, ApiError> {
    authorize_refocus(&state, &headers, "settings:write", true)?;
    let (profile, workspace) = active_refocus_context(&state)?;
    let mut result = migration::commit_cutover(
        &state.store,
        &profile,
        &workspace,
        state.legacy_proposal_dir.as_deref(),
        &state.legacy_support_files,
        &request,
    )
    .map_err(|error| ApiError::conflict(error.to_string()))?;
    result.retried_preparation_runs = state
        .store
        .retry_failed_daily_schedule_runs(
            &profile.id,
            "review and complete the legacy-data migration in Settings before changing a Daily candidate or applying Markdown",
            Utc::now(),
        )
        .map_err(|error| ApiError::internal(error.to_string()))?;
    Ok(Json(result))
}

async fn refocus_preview_workspace_settings(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<WorkspaceSettingsDraft>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "settings:write", true)?;
    let (settings, destination_example, preview_digest, _) =
        preview_workspace_settings(&state, input)?;
    Ok(Json(json!({
        "settings": settings,
        "destination_example": destination_example,
        "preview_digest": preview_digest,
        "changes_saved": false
    })))
}

async fn refocus_save_workspace_settings(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<SaveWorkspaceSettingsRequest>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "settings:write", true)?;
    let (settings, destination_example, preview_digest, workspace) =
        preview_workspace_settings(&state, input.settings)?;
    if preview_digest != input.preview_digest {
        return Err(ApiError::conflict(
            "workspace settings differ from the reviewed preview",
        ));
    }
    let expected = match (
        input.expected_profile_id.as_deref(),
        input.expected_updated_at,
    ) {
        (Some(id), Some(updated_at)) => Some((id, updated_at)),
        (None, None) => None,
        _ => {
            return Err(ApiError::bad_request(
                "expected profile ID and timestamp must be supplied together",
            ));
        }
    };
    let profile = state
        .store
        .save_active_workspace_profile_with_sync(
            workspace.root_binding(),
            &settings.timezone,
            &settings.daily_root,
            &settings.daily_pattern,
            settings.template_path.as_deref(),
            &settings.link_style,
            expected,
            settings.markdown_sync_enabled.unwrap_or(true),
        )
        .map_err(|error| ApiError::conflict(error.to_string()))?;
    Ok(Json(json!({
        "active_profile": profile,
        "destination_example": destination_example,
        "binding_matches": true,
        "changes_saved": true
    })))
}

fn preview_workspace_settings(
    state: &AppState,
    input: WorkspaceSettingsDraft,
) -> Result<(WorkspaceSettingsDraft, String, String, InspectedWorkspace), ApiError> {
    let workspace = inspect_refocus_workspace(state)?;
    let active = state
        .store
        .active_workspace_profile()
        .map_err(|error| ApiError::internal(error.to_string()))?;
    if input.markdown_sync_enabled == Some(false)
        && active.as_ref().is_some_and(|p| p.markdown_sync_enabled)
    {
        return Err(ApiError::conflict(
            "existing Markdown destinations cannot be disabled by local setup",
        ));
    }
    let settings = WorkspaceSettingsDraft {
        markdown_sync_enabled: Some(
            input.markdown_sync_enabled.unwrap_or(
                state
                    .store
                    .active_workspace_profile()
                    .map_err(|error| ApiError::internal(error.to_string()))?
                    .map(|p| p.markdown_sync_enabled)
                    .unwrap_or(true),
            ),
        ),
        timezone: input.timezone.trim().to_owned(),
        daily_root: input.daily_root.trim().trim_matches('/').to_owned(),
        daily_pattern: input.daily_pattern.trim().to_owned(),
        template_path: input
            .template_path
            .map(|path| path.trim().to_owned())
            .filter(|path| !path.is_empty()),
        link_style: input.link_style.trim().to_owned(),
    };
    let timezone = settings
        .timezone
        .parse::<chrono_tz::Tz>()
        .map_err(|_| ApiError::bad_request("timezone must be a valid IANA name"))?;
    let example_date = Utc::now().with_timezone(&timezone).date_naive();
    resolve_day(example_date, &settings.timezone)
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    if !matches!(settings.link_style.as_str(), "markdown" | "wikilink") {
        return Err(ApiError::bad_request(
            "link style must be markdown or wikilink",
        ));
    }
    let destination_example =
        render_daily_path(&settings.daily_root, &settings.daily_pattern, example_date)
            .map_err(|error| ApiError::bad_request(error.to_string()))?;
    workspace
        .resolve_markdown_path(
            std::path::Path::new(&destination_example),
            MarkdownPathMode::MayCreate,
        )
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    if settings.markdown_sync_enabled == Some(true)
        && active.as_ref().is_none_or(|p| !p.markdown_sync_enabled)
    {
        use cap_fs_ext::DirExt;
        use cap_primitives::fs::{AccessModes, AccessType};
        let destination = std::path::Path::new(&destination_example);
        let mut parent = destination.parent().unwrap_or(std::path::Path::new(""));
        while !parent.as_os_str().is_empty() && !workspace.directory().is_dir(parent) {
            parent = parent.parent().unwrap_or(std::path::Path::new(""));
        }
        let parent = if parent.as_os_str().is_empty() {
            std::path::Path::new(".")
        } else {
            parent
        };
        workspace.directory().access(parent, AccessType::Access(AccessModes { readable: false, writable: true, executable: true }))
            .map_err(|_| ApiError::bad_request("Markdown destination is not writable by the service. Select a writable mounted folder and preview it again; permissions and existing files have not been changed."))?;
    }
    if let Some(template_path) = settings.template_path.as_deref() {
        workspace
            .resolve_markdown_path(
                std::path::Path::new(template_path),
                MarkdownPathMode::ExistingFile,
            )
            .map_err(|error| ApiError::bad_request(error.to_string()))?;
    }
    let digest_input = json!({
        "root_binding": workspace.root_binding(),
        "settings": settings,
        "destination_example": destination_example
    });
    let preview_digest = format!(
        "{:x}",
        Sha256::digest(
            serde_json::to_vec(&digest_input)
                .map_err(|error| ApiError::internal(error.to_string()))?
        )
    );
    Ok((settings, destination_example, preview_digest, workspace))
}

fn active_refocus_workspace(state: &AppState) -> Result<WorkspaceProfile, ApiError> {
    active_refocus_context(state).map(|(profile, _)| profile)
}

fn active_refocus_context(
    state: &AppState,
) -> Result<(WorkspaceProfile, InspectedWorkspace), ApiError> {
    let workspace = inspect_refocus_workspace(state)?;
    let profile = state
        .store
        .active_workspace_profile()
        .map_err(|error| ApiError::internal(error.to_string()))?
        .ok_or_else(|| ApiError::conflict("review and save workspace settings first"))?;
    if profile.root_binding != workspace.root_binding() {
        return Err(ApiError::conflict(
            "the mounted workspace has changed; review and save workspace settings again",
        ));
    }
    Ok((profile, workspace))
}

fn require_cutover_for_daily_mutation(state: &AppState) -> Result<(), ApiError> {
    let (profile, workspace) = active_refocus_context(state)?;
    let report = migration::inventory_cutover(
        &state.store,
        &profile,
        &workspace,
        state.legacy_proposal_dir.as_deref(),
        &state.legacy_support_files,
    )
    .map_err(|error| ApiError::internal(error.to_string()))?;
    if report.cutover_status == "completed" || report.items.is_empty() {
        return Ok(());
    }
    Err(ApiError::conflict(
        "review and complete the legacy-data migration in Settings before changing a Daily candidate or applying Markdown",
    ))
}

fn inspect_refocus_workspace(state: &AppState) -> Result<InspectedWorkspace, ApiError> {
    InspectedWorkspace::inspect(state.workspace.canonical_root()).map_err(|error| {
        ApiError::conflict(format!("the mounted workspace is unavailable: {error}"))
    })
}

fn revision_recap_coverage(
    revision: Option<&log_inbox_core::models::ProposalRevision>,
    evidence: &[log_inbox_core::models::SnapshotEvidence],
    received: &[StoredLogEvent],
    effective: &[StoredLogEvent],
) -> Value {
    let unknown = || json!({"status":"unknown"});
    let Some(revision) = revision else {
        return unknown();
    };
    let compute = || -> anyhow::Result<Value> {
        let content: log_inbox_core::models::DailyRevisionContent =
            serde_json::from_value(revision.content.clone())?;
        anyhow::ensure!(
            content.recap.is_some() && revision.snapshot_id.is_some(),
            "recap or snapshot unavailable"
        );
        anyhow::ensure!(!evidence.is_empty() && evidence.iter().all(|e| e.available && e.disposition.as_deref().is_none_or(|d| d == "include")), "evidence unavailable or omitted");
        let received_by_id = received
            .iter()
            .map(|e| (e.id.as_str(), e))
            .collect::<HashMap<_, _>>();
        let effective_by_id = effective
            .iter()
            .map(|e| (e.id.as_str(), e))
            .collect::<HashMap<_, _>>();
        let mut ordered = evidence.iter().collect::<Vec<_>>();
        ordered.sort_by_key(|e| e.position);
        let mut events = Vec::with_capacity(ordered.len());
        for frozen in ordered {
            let original = received_by_id
                .get(frozen.event_id.as_str())
                .ok_or_else(|| anyhow::anyhow!("evidence unavailable"))?;
            let effective = effective_by_id
                .get(frozen.event_id.as_str())
                .ok_or_else(|| anyhow::anyhow!("effective evidence unavailable"))?;
            anyhow::ensure!(
                log_inbox_core::evidence_event_digest(original)? == frozen.event_digest,
                "evidence changed"
            );
            anyhow::ensure!(original.metadata == effective.metadata, "evidence edited");
            events.push((*original).clone());
        }
        llm::recap_coverage(&content, &events).map_err(anyhow::Error::msg)
    };
    compute().unwrap_or_else(|_| unknown())
}

fn reviewed_recap_coverage_value(
    reviewed: Option<&Value>,
    reviewed_content: Option<&ProposalRevision>,
    current: Option<&ProposalRevision>,
    projection_hash: &str,
    current_coverage: &Value,
) -> Value {
    let Some(content) = reviewed_content else {
        return Value::Null;
    };
    if content.content.get("recap").is_none_or(Value::is_null) {
        return Value::Null;
    }
    if reviewed.is_some_and(|review| {
        review["projection_hash"].as_str() == Some(projection_hash)
            && current.is_some_and(|revision| {
                review["revision_id"].as_str() == Some(revision.id.as_str())
                    && content.id == revision.id
            })
    }) {
        current_coverage.clone()
    } else {
        json!({"status":"unknown"})
    }
}

async fn refocus_daily_day(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(date): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "logs:read", false)?;
    let local_date = NaiveDate::parse_from_str(&date, "%Y-%m-%d")
        .map_err(|_| ApiError::bad_request("date must use YYYY-MM-DD"))?;
    let profile = active_refocus_workspace(&state)?;
    let review_projection_hash = state
        .store
        .daily_review_projection_hash(&profile.id, local_date)
        .map_err(generation::database_error)?;
    let reviewed_revision = state
        .store
        .reviewed_daily_revision(&profile.id, local_date)
        .map_err(generation::database_error)?;
    let frozen_day = state
        .store
        .daily_day(&profile.id, local_date)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let window = effective_daily_window(local_date, &profile, frozen_day.as_ref())
        .map_err(ApiError::bad_request)?;
    let mut evidence = state
        .store
        .get_events_between(window.start_utc, window.end_utc, DAILY_EVIDENCE_LIMIT)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let owner_note_events = take_owner_notes(&mut evidence.events);
    let space_snapshot = log_inbox_core::space::snapshot(&state.store, &profile.id).ok();
    let received_events = evidence.events.clone();
    let mut effective_events = evidence.events.clone();
    state
        .store
        .apply_event_metadata_overrides(&profile.id, &mut effective_events)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    evidence.events = effective_events;
    let event_count = evidence.events.len();
    let event_json = received_events
        .iter()
        .zip(evidence.events.iter())
        .map(|(received, effective)| {
            let mut value = serde_json::to_value(received).unwrap_or(Value::Null);
            if let Some(object) = value.as_object_mut() {
                object.insert("effective_metadata".to_owned(), json!(effective.metadata));
                object.insert(
                    "space_path".to_owned(),
                    daily_space_path(space_snapshot.as_ref(), &effective.metadata),
                );
            }
            value
        })
        .collect::<Vec<_>>();
    let manual_entries = state
        .store
        .manual_daily_entries(&profile.id, local_date)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    // Notes typed in with quick add carry hours and a Space path; the rest are older Daily notes.
    let owner_note_ids = owner_note_events
        .iter()
        .map(|event| event.id.as_str())
        .collect::<HashSet<_>>();
    let owner_notes = owner_note_events
        .iter()
        .filter(|event| event.metadata.get("manual_entry_deleted") != Some(&json!(true)))
        .map(|event| {
            json!({
                "id": event.id,
                "text": event.message,
                "minutes": event.metadata.get("manual_minutes").and_then(Value::as_i64),
                "path": event.metadata.get("space_path").cloned().unwrap_or(Value::Null),
                "space_path": daily_space_path(space_snapshot.as_ref(), &event.metadata),
            })
        })
        .collect::<Vec<_>>();
    let legacy_manual_entries = manual_entries
        .iter()
        .filter(|entry| !owner_note_ids.contains(entry.id.as_str()))
        .collect::<Vec<_>>();
    let current_revision = state
        .store
        .current_proposal_revision(&profile.id, local_date)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let current_snapshot = match current_revision
        .as_ref()
        .and_then(|revision| revision.snapshot_id.as_deref())
    {
        Some(snapshot_id) => state
            .store
            .evidence_snapshot(snapshot_id)
            .map_err(|error| ApiError::internal(error.to_string()))?,
        None => None,
    };
    let current_snapshot_evidence = match current_snapshot.as_ref() {
        Some(snapshot) => state
            .store
            .snapshot_evidence(&snapshot.id)
            .map_err(|error| ApiError::internal(error.to_string()))?,
        None => Vec::new(),
    };
    let current_context_snapshot = match current_revision.as_ref() {
        Some(revision) => state
            .store
            .proposal_context_snapshot(&revision.id)
            .map_err(|error| ApiError::internal(error.to_string()))?,
        None => None,
    };
    let active_deferrals = match current_revision.as_ref() {
        Some(revision) => state
            .store
            .active_daily_evidence_deferrals(&profile.id, local_date, &revision.id)
            .map_err(|error| ApiError::internal(error.to_string()))?,
        None => Vec::new(),
    };
    let deferred_event_ids = active_deferrals
        .iter()
        .map(|deferral| deferral.event_id.as_str())
        .collect::<HashSet<_>>();
    let live_event_ids = evidence
        .events
        .iter()
        .filter(|event| !deferred_event_ids.contains(event.id.as_str()))
        .map(|event| event.id.as_str())
        .collect::<Vec<_>>();
    let live_manual_ids = manual_entries
        .iter()
        .map(|entry| entry.id.as_str())
        .collect::<Vec<_>>();
    let current_content = current_revision.as_ref().and_then(|revision| {
        serde_json::from_value::<DailyRevisionContent>(revision.content.clone()).ok()
    });
    let candidate_freshness = current_revision.as_ref().map(|_| {
        let stored_manual_ids = current_content
            .as_ref()
            .map(|content| content.manual_entry_ids.as_slice())
            .unwrap_or_default();
        let stored_event_ids = current_snapshot
            .as_ref()
            .map(|snapshot| snapshot.event_ids.as_slice())
            .unwrap_or_default();
        if !has_new_automated_evidence(&live_event_ids, stored_event_ids)
            && stored_manual_ids
                .iter()
                .map(String::as_str)
                .eq(live_manual_ids)
        {
            "current"
        } else {
            "update_available"
        }
    });
    let preview_markdown = current_content.as_ref().map(|content| {
        llm::render_daily_revision_preview(content, &manual_entries, &current_snapshot_evidence)
    });
    let expired_evidence_count = current_snapshot_evidence
        .iter()
        .filter(|item| !item.available)
        .count();
    // Agent updates that arrived after the current revision and were not
    // skipped. Owner notes were taken out above: they are never "new activity".
    let new_event_ids: Vec<&str> = if current_revision.is_some() {
        live_event_ids
            .iter()
            .copied()
            .filter(|event_id| {
                current_snapshot.as_ref().is_none_or(|snapshot| {
                    !snapshot.event_ids.iter().any(|stored| stored == event_id)
                })
            })
            .collect()
    } else {
        Vec::new()
    };
    let new_evidence_count = new_event_ids.len();
    let apply_status = state
        .store
        .latest_apply_operation(&profile.id, local_date)
        .map_err(|error| ApiError::internal(error.to_string()))?
        .as_ref()
        .map(public_apply_operation);
    let recap_coverage = revision_recap_coverage(
        current_revision.as_ref(),
        &current_snapshot_evidence,
        &received_events,
        &evidence.events,
    );
    let reviewed_content = reviewed_revision
        .as_ref()
        .and_then(|r| r["revision_id"].as_str())
        .map(|id| state.store.proposal_revision(id))
        .transpose()
        .map_err(generation::database_error)?
        .flatten();
    let reviewed_recap_coverage = reviewed_recap_coverage_value(
        reviewed_revision.as_ref(),
        reviewed_content.as_ref(),
        current_revision.as_ref(),
        &review_projection_hash,
        &recap_coverage,
    );
    Ok(Json(json!({
        "workspace_id": profile.id,
        "local_date": local_date,
        "timezone": window.timezone,
        "start_utc": window.start_utc,
        "end_utc": window.end_utc,
        "destination_path": window.destination_path,
        "day": frozen_day,
        "generation_attempt": public_generation_attempt(&state.store, state.store.latest_generation_attempt(&profile.id, local_date).map_err(generation::database_error)?)?,
        "generation_provenance": current_revision.as_ref().map(|r| state.store.generation_revision_provenance(&r.id)).transpose().map_err(generation::database_error)?.flatten(),
        "automated_evidence": {
            "events": event_json,
            "returned_count": event_count,
            "truncated": evidence.truncated,
            "limit": evidence.limit
        },
        "manual_entries": legacy_manual_entries,
        "owner_notes": owner_notes,
        "review_projection_hash": review_projection_hash,
        "current_revision_reviewed": reviewed_revision.as_ref().is_some_and(|r| r["projection_hash"].as_str()==Some(review_projection_hash.as_str()) && current_revision.as_ref().is_some_and(|c|r["revision_id"].as_str()==Some(c.id.as_str()))),
        "reviewed_preview_markdown": reviewed_revision.as_ref().and_then(|r|r.get("preview_markdown")),
        "recap_coverage": recap_coverage,
        "reviewed_recap_coverage": reviewed_recap_coverage,
        "reviewed_revision": reviewed_revision,
        "current_revision": current_revision,
        "revision_preparation_mode": current_revision.as_ref().map(|revision| revision_preparation_mode(&state, &revision.id)).transpose()?,
        "revision_reference_mode": current_context_snapshot.as_ref().and_then(|snapshot| snapshot.payload.get("reference_mode")).and_then(Value::as_str).unwrap_or("configured"),
        "current_snapshot": current_snapshot,
        "current_context_snapshot": current_context_snapshot.as_ref().map(public_context_snapshot),
        "current_snapshot_evidence": current_snapshot_evidence,
        "active_late_evidence_deferrals": active_deferrals,
        "candidate_freshness": candidate_freshness,
        "new_evidence_count": new_evidence_count,
        "new_event_ids": new_event_ids,
        "expired_evidence_count": expired_evidence_count,
        "evidence_complete": expired_evidence_count == 0,
        "preview_markdown": preview_markdown,
        "apply_status": apply_status
    })))
}

/// Where Space places an event: `[{id, name}, ...]` from product down, or null.
fn daily_space_path(
    snapshot: Option<&log_inbox_core::space::Snapshot>,
    meta: &serde_json::Map<String, Value>,
) -> Value {
    let Some(snapshot) = snapshot else {
        return Value::Null;
    };
    let resolved = log_inbox_core::space::resolve(&Value::Object(meta.clone()), snapshot);
    let mut chain = Vec::new();
    let mut current = resolved.feature_id.or(resolved.product_id);
    while let Some(id) = current {
        let Some(node) = snapshot.nodes.iter().find(|node| node.id == id) else {
            break;
        };
        if matches!(node.kind.as_str(), "product" | "feature") {
            chain.push(json!({"id": node.id, "name": node.name}));
        }
        current = node.parent_id;
        if chain.len() > 16 {
            break;
        }
    }
    if chain.is_empty() {
        return Value::Null;
    }
    chain.reverse();
    Value::Array(chain)
}

fn public_generation_attempt(
    store: &Store,
    value: Option<Value>,
) -> Result<Option<Value>, ApiError> {
    value
        .map(|mut value| {
            if let Some(id) = value["id"].as_str() {
                value["model_selection"] = store
                    .generation_attempt_provenance(id)
                    .map_err(generation::database_error)?
                    .unwrap_or(Value::Null);
            }
            Ok(value)
        })
        .transpose()
}

async fn refocus_daily_context(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(date): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "logs:read", false)?;
    authorize_refocus(&state, &headers, "knowledge:read", false)?;
    let local_date = NaiveDate::parse_from_str(&date, "%Y-%m-%d")
        .map_err(|_| ApiError::bad_request("date must use YYYY-MM-DD"))?;
    let (profile, workspace) = active_refocus_context(&state)?;
    let revision = state
        .store
        .current_proposal_revision(&profile.id, local_date)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let Some(revision) = revision else {
        return Ok(Json(json!({
            "workspace_id": profile.id,
            "local_date": local_date,
            "status": "none",
            "mode": "exact_links_only",
            "workstreams": [],
            "message": "Generate a Daily candidate to capture Knowledge links."
        })));
    };
    let context_snapshot = state
        .store
        .proposal_context_snapshot(&revision.id)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let Some(context_snapshot) = context_snapshot else {
        return Ok(Json(json!({
            "workspace_id": profile.id,
            "local_date": local_date,
            "revision_id": revision.id,
            "status": "none",
            "mode": "exact_links_only",
            "workstreams": [],
            "message": "This candidate did not use Knowledge links."
        })));
    };
    let diagnostics = context_snapshot.payload.get("diagnostics");
    if context_snapshot
        .payload
        .get("reference_mode")
        .and_then(Value::as_str)
        == Some("none")
    {
        return Ok(Json(
            json!({"workspace_id":profile.id,"local_date":local_date,"revision_id":revision.id,"status":"none","mode":"none","reference_mode":"none","workstreams":[],"message":"Generated without reference notes."}),
        ));
    }
    let generated_unavailable = diagnostics
        .and_then(|value| value.get("resolution_error_code"))
        .is_some();
    let mut status = if generated_unavailable {
        "unavailable"
    } else {
        "current"
    };
    let mut message = if generated_unavailable {
        "Knowledge resolution was unavailable when this candidate was generated."
    } else {
        "Knowledge links match the frozen candidate."
    };
    if !generated_unavailable {
        let freshness = current_context_freshness(
            &state,
            &profile,
            &workspace,
            local_date,
            &revision,
            &context_snapshot,
        )?;
        status = freshness.0;
        message = freshness.1;
    }
    let notes = context_snapshot
        .payload
        .get("used_notes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let note_titles = notes
        .iter()
        .filter_map(|note| {
            Some((
                note.get("path")?.as_str()?.to_owned(),
                note.get("title")?.as_str()?.to_owned(),
            ))
        })
        .collect::<HashMap<_, _>>();
    let excerpts = context_snapshot
        .payload
        .get("excerpts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|excerpt| Some((excerpt.get("id")?.as_str()?.to_owned(), excerpt.clone())))
        .collect::<HashMap<_, _>>();
    let workstream_excerpts = context_snapshot
        .payload
        .get("workstream_excerpts")
        .and_then(Value::as_object);
    let applied_exclusions = frozen_context_exclusions(Some(&context_snapshot));
    let attached_links = serde_json::from_value::<DailyRevisionContent>(revision.content.clone())
        .map(|content| {
            content
                .workstreams
                .into_iter()
                .map(|workstream| {
                    (
                        workstream.id,
                        workstream
                            .canonical_links
                            .into_iter()
                            .collect::<HashSet<_>>(),
                    )
                })
                .collect::<HashMap<_, _>>()
        })
        .unwrap_or_default();
    let mut grouped = BTreeMap::<String, BTreeMap<String, Value>>::new();
    for resolved in context_snapshot
        .payload
        .get("resolved_groups")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(workstream_id) = resolved.get("canonical_group_id").and_then(Value::as_str) else {
            continue;
        };
        let Some(path) = resolved.get("canonical_note_path").and_then(Value::as_str) else {
            continue;
        };
        let canonical_link = resolved
            .get("canonical_link")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let attached = attached_links
            .get(workstream_id)
            .is_some_and(|links| links.contains(canonical_link));
        grouped
            .entry(workstream_id.to_owned())
            .or_default()
            .entry(path.to_owned())
            .or_insert_with(|| {
                let excerpt = workstream_excerpts
                    .and_then(|workstreams| workstreams.get(workstream_id))
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .filter_map(|id| excerpts.get(id))
                    .find(|excerpt| {
                        excerpt.get("note_path").and_then(Value::as_str) == Some(path)
                    });
                json!({
                    "path": path,
                    "title": note_titles.get(path).cloned().unwrap_or_else(|| path.to_owned()),
                    "canonical_link": canonical_link,
                    "attached": attached,
                    "reason": resolved.get("reason").and_then(Value::as_str),
                    "matched_fields": resolved.get("matched_fields").and_then(Value::as_array).cloned().unwrap_or_default(),
                    "excluded": applied_exclusions.contains(&(workstream_id.to_owned(), path.to_owned())),
                    "excerpt": excerpt.map(|excerpt| json!({
                        "id": excerpt.get("id").and_then(Value::as_str),
                        "text": excerpt.get("text").and_then(Value::as_str),
                        "text_digest": excerpt.get("text_digest").and_then(Value::as_str),
                        "reason": excerpt.get("reason").and_then(Value::as_str),
                    })),
                })
            });
    }
    let workstreams = grouped
        .into_iter()
        .map(|(id, notes)| json!({"id": id, "notes": notes.into_values().collect::<Vec<_>>() }))
        .collect::<Vec<_>>();
    Ok(Json(json!({
        "workspace_id": profile.id,
        "local_date": local_date,
        "revision_id": revision.id,
        "status": status,
        "mode": if context_snapshot.payload.get("preparation_mode").and_then(Value::as_str) == Some("source_based") { "exact_links_only" } else if context_snapshot.payload.get("schema_version").and_then(Value::as_u64) == Some(2) { "bounded_knowledge" } else { "exact_links_only" },
        "message": message,
        "snapshot": public_context_snapshot(&context_snapshot),
        "workstreams": workstreams,
    })))
}

fn current_context_freshness(
    state: &AppState,
    profile: &WorkspaceProfile,
    workspace: &InspectedWorkspace,
    _local_date: NaiveDate,
    revision: &ProposalRevision,
    context_snapshot: &log_inbox_core::models::ContextSnapshot,
) -> Result<(&'static str, &'static str), ApiError> {
    if context_snapshot
        .payload
        .get("reference_mode")
        .and_then(Value::as_str)
        == Some("none")
    {
        return Ok(("none", "Generated without reference notes."));
    }
    let used_note_paths = context_relevant_note_paths(revision, &context_snapshot.payload);
    let collections = state
        .store
        .list_knowledge_collections(&profile.id)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let mappings = state
        .store
        .list_context_mappings(&profile.id)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    if context_snapshot
        .payload
        .get("resolver_version")
        .and_then(Value::as_str)
        == Some("none")
    {
        return Ok(
            if collections.iter().any(|collection| collection.enabled)
                || mappings.iter().any(|mapping| mapping.enabled)
            {
                (
                    "changed",
                    "Reference notes are now configured. Regenerate to use them.",
                )
            } else {
                ("none", "This draft did not use reference notes.")
            },
        );
    }
    let fingerprints = match knowledge::current_fingerprints(workspace, &collections, &mappings) {
        Ok(fingerprints) => fingerprints,
        Err(_) => {
            return Ok((
                "unavailable",
                "Frozen links are preserved, but their current sources could not be checked.",
            ));
        }
    };
    if used_note_paths
        .iter()
        .any(|path| !fingerprints.note_paths.contains(path))
    {
        return Ok((
            "invalid",
            "A canonical note used by this revision was removed or excluded. Regenerate before Apply.",
        ));
    }
    let digest_matches = context_snapshot
        .payload
        .get("used_notes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|note| {
            Some((
                note.get("path")?.as_str()?,
                note.get("usable_digest")?.as_str()?,
            ))
        })
        .all(|(path, digest)| {
            fingerprints
                .usable_digests
                .get(path)
                .is_some_and(|current| current == digest)
        });
    let expected_resolver = if state
        .llm_config
        .as_ref()
        .is_some_and(llm::knowledge_text_stays_local)
    {
        knowledge::KNOWLEDGE_RESOLVER_VERSION
    } else {
        "exact-v1"
    };
    let resolver_matches = context_snapshot
        .payload
        .get("resolver_version")
        .and_then(Value::as_str)
        == Some(expected_resolver);
    let root_matches = context_snapshot
        .payload
        .get("root_binding")
        .and_then(Value::as_str)
        == Some(workspace.root_binding());
    let configuration_matches = context_snapshot
        .payload
        .get("configuration_digest")
        .and_then(Value::as_str)
        == Some(fingerprints.configuration_digest.as_str());
    let catalog_matches = context_snapshot
        .payload
        .get("catalog_digest")
        .and_then(Value::as_str)
        == Some(fingerprints.catalog_digest.as_str());
    let uses_excerpts = context_snapshot
        .payload
        .get("excerpts")
        .and_then(Value::as_array)
        .is_some_and(|excerpts| !excerpts.is_empty());
    if resolver_matches
        && root_matches
        && configuration_matches
        && catalog_matches
        && digest_matches
    {
        Ok(if uses_excerpts {
            (
                "current",
                "Knowledge links and excerpts match the frozen candidate.",
            )
        } else {
            ("current", "Knowledge links match the frozen candidate.")
        })
    } else {
        Ok((
            "changed",
            "Knowledge links, excerpts, or source metadata changed. Regenerate to use the latest setup.",
        ))
    }
}

fn context_relevant_note_paths(revision: &ProposalRevision, payload: &Value) -> Vec<String> {
    let excerpt_paths = payload
        .get("excerpts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|excerpt| excerpt.get("note_path").and_then(Value::as_str))
        .map(str::to_owned)
        .collect::<BTreeSet<_>>();
    if excerpt_paths.is_empty() {
        attached_context_note_paths(revision, payload)
    } else {
        excerpt_paths.into_iter().collect()
    }
}

fn attached_context_note_paths(revision: &ProposalRevision, payload: &Value) -> Vec<String> {
    let attached = serde_json::from_value::<DailyRevisionContent>(revision.content.clone())
        .map(|content| {
            content
                .workstreams
                .into_iter()
                .map(|workstream| {
                    (
                        workstream.id,
                        workstream
                            .canonical_links
                            .into_iter()
                            .collect::<HashSet<_>>(),
                    )
                })
                .collect::<HashMap<_, _>>()
        })
        .unwrap_or_default();
    payload
        .get("resolved_groups")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|resolved| {
            let workstream_id = resolved.get("canonical_group_id")?.as_str()?;
            let canonical_link = resolved.get("canonical_link")?.as_str()?;
            if !attached
                .get(workstream_id)
                .is_some_and(|links| links.contains(canonical_link))
            {
                return None;
            }
            resolved
                .get("canonical_note_path")?
                .as_str()
                .map(str::to_owned)
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn ensure_context_applyable(state: &AppState, local_date: NaiveDate) -> Result<(), ApiError> {
    let (profile, workspace) = active_refocus_context(state)?;
    let Some(revision) = state
        .store
        .current_proposal_revision(&profile.id, local_date)
        .map_err(|error| ApiError::internal(error.to_string()))?
    else {
        return Ok(());
    };
    let Some(context_snapshot) = state
        .store
        .proposal_context_snapshot(&revision.id)
        .map_err(|error| ApiError::internal(error.to_string()))?
    else {
        return Ok(());
    };
    if current_context_freshness(
        state,
        &profile,
        &workspace,
        local_date,
        &revision,
        &context_snapshot,
    )?
    .0 == "invalid"
    {
        return Err(ApiError::conflict(
            "a canonical note used by this candidate was removed or excluded; regenerate before Apply",
        ));
    }
    Ok(())
}

async fn refocus_daily_overview(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<DailyOverviewQuery>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "logs:read", false)?;
    let profile = state
        .store
        .active_workspace_profile()
        .map_err(|error| ApiError::internal(error.to_string()))?
        .ok_or_else(|| ApiError::conflict("review Daily settings first"))?;
    active_refocus_workspace(&state)?;
    let timezone = profile
        .timezone
        .parse::<chrono_tz::Tz>()
        .map_err(|_| ApiError::internal("the saved workspace timezone is invalid"))?;
    let today = Utc::now().with_timezone(&timezone).date_naive();
    let limit = query
        .limit
        .unwrap_or(
            state
                .store
                .recent_days_preference(&profile.id)
                .map_err(|error| ApiError::internal(error.to_string()))?,
        )
        .clamp(1, 31);
    let automation = state
        .store
        .daily_automation_settings(&profile.id)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let scan_days = usize::from(
        automation
            .catch_up_days
            .max(automation.raw_retention_days)
            .min(90),
    )
    .max(limit);
    let dates = (0..scan_days)
        .map(|offset| today - Duration::days(offset as i64))
        .collect::<Vec<_>>();
    let overview_facts = state
        .store
        .daily_overview_facts(&profile.id, &profile.timezone, &dates)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let mut days = Vec::new();

    for facts in overview_facts {
        if days.len() >= limit {
            break;
        }
        if facts.local_date != today
            && facts.event_count == 0
            && facts.manual_entry_count == 0
            && facts.day.is_none()
            && facts.schedule_run.is_none()
        {
            continue;
        }
        let reviewed = state
            .store
            .reviewed_daily_revision(&profile.id, facts.local_date)
            .map_err(generation::database_error)?;
        let projection = if reviewed.is_some() {
            state
                .store
                .daily_review_projection_hash(&profile.id, facts.local_date)
                .map_err(generation::database_error)?
        } else {
            String::new()
        };
        let current_reviewed = reviewed.as_ref().is_some_and(|r| {
            r["projection_hash"].as_str() == Some(projection.as_str())
                && facts
                    .revision
                    .as_ref()
                    .is_some_and(|c| r["revision_id"].as_str() == Some(c.id.as_str()))
        });
        let status = daily_overview_status(
            facts.local_date,
            today,
            facts.day.as_ref(),
            facts.revision.as_ref(),
            facts.apply_operation.as_ref(),
            facts.schedule_run.as_ref(),
            facts.event_count > 0,
            facts.manual_entry_count > 0,
            facts.new_evidence_count > 0 || facts.manual_entries_changed,
        );
        let status = if current_reviewed && status == "in_review" {
            "reviewed"
        } else {
            status
        };
        days.push(json!({
            "current_revision_reviewed": current_reviewed,
            "local_date": facts.local_date,
            "status": status,
            "event_count": facts.event_count,
            "manual_entry_count": facts.manual_entry_count,
            "generation_status": facts.day.as_ref().map(|day| day.generation_status.as_str()),
            "review_status": facts.day.as_ref().map(|day| day.review_status.as_str()),
            "freshness": facts.day.as_ref().map(|day| day.freshness.as_str()),
            "revision_number": facts.revision.as_ref().map(|revision| revision.revision_number),
            "new_evidence_count": facts.new_evidence_count,
            "manual_entries_changed": facts.manual_entries_changed,
            "expired_evidence_count": facts.expired_evidence_count,
            "evidence_complete": facts.expired_evidence_count == 0,
            "schedule_state": facts.schedule_run.as_ref().map(|run| run.state.as_str()),
            "schedule_attempts": facts.schedule_run.as_ref().map(|run| run.attempts),
            "schedule_retry_at": facts.schedule_run.as_ref().map(|run| run.next_attempt_at),
            "schedule_error": facts.schedule_run.as_ref().and_then(|run| run.last_error.as_deref()),
        }));
    }

    let missed_count = days.iter().filter(|day| day["status"] == "missed").count();
    let update_count = days
        .iter()
        .filter(|day| day["status"] == "update_available")
        .count();
    let failed_count = days
        .iter()
        .filter(|day| day["status"] == "generation_failed")
        .count();
    let intake_window =
        resolve_day(today, &profile.timezone).map_err(|e| ApiError::bad_request(e.to_string()))?;
    let intake = state
        .store
        .intake_summary(intake_window.start_utc, intake_window.end_utc)
        .map_err(|e| ApiError::internal(e.to_string()))?;
    Ok(Json(json!({
        "workspace_id": profile.id,
        "server_now": Utc::now(),
        "today": today,
        "timezone": profile.timezone,
        "recent_days": limit,
        "missed_count": missed_count,
        "update_count": update_count,
        "failed_count": failed_count,
        "active_generation": public_generation_attempt(&state.store, state.store.active_generation_attempt().map_err(generation::database_error)?)?,
        "intake": intake,
        "window_start": today - Duration::days((scan_days - 1) as i64),
        "days": days,
    })))
}

/// Per-day activity counts for one calendar month: the Daily rail calendar draws
/// a dot on every day that has activity or notes.
async fn refocus_daily_month(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(month): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "logs:read", false)?;
    let first = NaiveDate::parse_from_str(&format!("{month}-01"), "%Y-%m-%d")
        .map_err(|_| ApiError::bad_request("month must use YYYY-MM"))?;
    let profile = state
        .store
        .active_workspace_profile()
        .map_err(|error| ApiError::internal(error.to_string()))?
        .ok_or_else(|| ApiError::conflict("review Daily settings first"))?;
    let mut dates = Vec::new();
    let mut day = first;
    while day.format("%Y-%m").to_string() == month {
        dates.push(day);
        day += Duration::days(1);
    }
    let facts = state
        .store
        .daily_overview_facts(&profile.id, &profile.timezone, &dates)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let days = facts
        .into_iter()
        .map(|facts| {
            json!({
                "local_date": facts.local_date,
                "event_count": facts.event_count,
                "manual_entry_count": facts.manual_entry_count,
            })
        })
        .collect::<Vec<_>>();
    Ok(Json(json!({ "month": month, "days": days })))
}

/// When the newest agent report arrived, for the shared footer. It needs no
/// workspace setup, so every page can show it.
async fn refocus_activity_latest(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "logs:read", false)?;
    let now = Utc::now();
    let summary = state
        .store
        .intake_summary(now - Duration::days(1), now + Duration::minutes(1))
        .map_err(|error| ApiError::internal(error.to_string()))?;
    Ok(Json(json!({
        "latest_received_at": summary["latest_received_at"],
        "server_now": now,
    })))
}

#[allow(clippy::too_many_arguments)]
fn daily_overview_status(
    date: NaiveDate,
    today: NaiveDate,
    day: Option<&DailyDay>,
    revision: Option<&ProposalRevision>,
    apply: Option<&ApplyOperation>,
    schedule_run: Option<&log_inbox_core::models::DailyScheduleRun>,
    has_automated_input: bool,
    has_manual_input: bool,
    update_available: bool,
) -> &'static str {
    if apply.is_some_and(|operation| operation.state != "finalized") {
        "apply_attention"
    } else if apply.is_some_and(|operation| operation.state == "finalized")
        || day.is_some_and(|day| day.review_status == "applied")
    {
        if update_available {
            "update_available"
        } else {
            "applied"
        }
    } else if day.is_some_and(|day| day.review_status == "dismissed") {
        "dismissed"
    } else if update_available {
        "update_available"
    } else if revision.is_some() {
        "in_review"
    } else if day.is_some_and(|day| day.generation_status == "failed")
        || schedule_run.is_some_and(|run| run.state == "failed")
    {
        "generation_failed"
    } else if day.is_some_and(|day| matches!(day.generation_status.as_str(), "queued" | "running"))
    {
        "generating"
    } else if has_automated_input
        && date < today
        && !schedule_run.is_some_and(|run| matches!(run.state.as_str(), "pending" | "claimed"))
    {
        "missed"
    } else if has_manual_input {
        "notes_unreviewed"
    } else if schedule_run.is_some_and(|run| matches!(run.state.as_str(), "pending" | "claimed")) {
        "scheduled"
    } else {
        "not_started"
    }
}

async fn refocus_daily_apply_preview(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(date): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "logs:read", false)?;
    require_cutover_for_daily_mutation(&state)?;
    let local_date = NaiveDate::parse_from_str(&date, "%Y-%m-%d")
        .map_err(|_| ApiError::bad_request("date must use YYYY-MM-DD"))?;
    ensure_context_applyable(&state, local_date)?;
    let material = daily_apply_material(&state, local_date)?;
    let plan = material.plan;
    let updated_content_hash = daily_writer::digest(&plan.updated_content);
    Ok(Json(json!({
        "workspace_id": material.profile.id,
        "local_date": local_date,
        "destination_path": material.day.destination_path,
        "revision_id": material.revision.id,
        "revision_content_hash": material.revision.content_hash,
        "review_projection_hash": material.review_projection_hash,
        "block_id": material.day.block_id,
        "will_create_note": !material.target_exists,
        "template_used": material.template_used,
        "previous_block": plan.previous_block,
        "next_block": plan.next_block,
        "expected_old_block_hash": plan.expected_old_block_hash,
        "intended_new_block_hash": plan.intended_new_block_hash,
        "expected_target_exists": material.target_exists,
        "expected_original_content_hash": daily_writer::digest(&material.original_content),
        "updated_content_hash": updated_content_hash
    })))
}

async fn refocus_daily_apply(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(date): AxumPath<String>,
    Json(input): Json<ApplyDailyRequest>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "vault:write", true)?;
    require_cutover_for_daily_mutation(&state)?;
    if !active_refocus_workspace(&state)?.markdown_sync_enabled {
        return Err(ApiError::conflict("Markdown sync is off"));
    }
    let local_date = NaiveDate::parse_from_str(&date, "%Y-%m-%d")
        .map_err(|_| ApiError::bad_request("date must use YYYY-MM-DD"))?;
    let profile = active_refocus_workspace(&state)?;
    if let Some(expected) = input.expected_review_projection_hash.as_deref() {
        let current = state
            .store
            .daily_review_projection_hash(&profile.id, local_date)
            .map_err(generation::database_error)?;
        if expected != current {
            return Err(ApiError::conflict(
                "Daily review projection changed; preview Apply again",
            ));
        }
    }
    let operation_id = apply_operation_id(&profile.id, local_date, &input);
    let _guard = state
        .apply_lock
        .lock()
        .map_err(|_| ApiError::internal("Daily Apply lock is unavailable"))?;
    let existing_operation = state
        .store
        .apply_operation(&operation_id)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    if existing_operation.as_ref().is_some_and(|op| {
        op.failure_reason
            .as_deref()
            .is_some_and(|reason| reason.contains("; superseded by explicitly confirmed Apply "))
    }) {
        return Err(ApiError::conflict(
            "this Apply journal was superseded; reload and use the newer confirmed operation",
        ));
    }
    if let Some(operation) = existing_operation
        .as_ref()
        .filter(|operation| operation.state == "finalized")
    {
        validate_apply_operation_approval(operation, &input)?;
        if let Some(expected) = input.expected_review_projection_hash.as_deref() {
            state
                .store
                .validate_daily_review_replay(
                    &profile.id,
                    local_date,
                    &input.expected_revision_id,
                    expected,
                )
                .map_err(|error| ApiError::conflict(error.to_string()))?;
        }
        cleanup_applied_pending_proposals(&state, operation);
        return Ok(Json(json!({
            "operation": public_apply_operation(operation),
            "destination_path": input.destination_path,
            "idempotent": true
        })));
    }
    if existing_operation.is_none() {
        state
            .store
            .ensure_no_pending_knowledge_write(&profile.id, &input.destination_path)
            .map_err(|error| ApiError::conflict(error.to_string()))?;
        ensure_context_applyable(&state, local_date)?;
    }

    let material = daily_apply_material(&state, local_date)?;
    validate_apply_material_approval(&material, &input)?;
    let operation = match existing_operation {
        Some(operation) => {
            validate_apply_operation_approval(&operation, &input)?;
            operation
        }
        None => {
            if material.plan.expected_old_block_hash != input.expected_old_block_hash {
                return Err(ApiError::conflict(
                    "the approved Daily block changed; preview Apply again",
                ));
            }
            state
                .store
                .prepare_apply_operation_with_review_and_conflict_resolution(
                    &PrepareApplyOperation {
                        id: operation_id.clone(),
                        workspace_id: material.profile.id.clone(),
                        local_date,
                        revision_id: material.revision.id.clone(),
                        revision_content_hash: material.revision.content_hash.clone(),
                        destination_path: material.day.destination_path.clone(),
                        expected_old_block_hash: material.plan.expected_old_block_hash.clone(),
                        intended_new_block_hash: material.plan.intended_new_block_hash.clone(),
                        expected_target_exists: material.target_exists,
                        expected_original_content_hash: daily_writer::digest(
                            &material.original_content,
                        ),
                        intended_updated_content_hash: daily_writer::digest(
                            &material.plan.updated_content,
                        ),
                        temporary_name: daily_writer::temporary_name(
                            &material.target,
                            &operation_id,
                        )
                        .map_err(|error| ApiError::internal(error.to_string()))?,
                        recovery_payload: Some(material.original_content.clone()),
                        recovery_path: None,
                    },
                    Some((
                        &material.review_projection_hash,
                        &material.review_preview_markdown,
                    )),
                    input.expected_review_projection_hash.is_some(),
                )
                .map_err(|error| ApiError::conflict(error.to_string()))?
        }
    };
    let operation = execute_daily_apply(&state, &material, operation)?;
    Ok(Json(json!({
        "operation": public_apply_operation(&operation),
        "destination_path": material.day.destination_path,
        "idempotent": false
    })))
}

fn public_apply_operation(operation: &ApplyOperation) -> Value {
    json!({
        "id": operation.id,
        "state": operation.state,
        "failure_reason": operation.failure_reason.as_deref().map(|reason| if reason.contains("; superseded by explicitly confirmed Apply ") {"Superseded by a newer confirmed Apply."} else if reason.starts_with("verified_conflict:") {"The saved file changed. Review a fresh preview before confirming Apply."} else {reason}),
        "created_at": operation.created_at,
        "updated_at": operation.updated_at,
        "can_preview_again": operation.state=="reconciliation_required" && operation.failure_reason.as_deref().is_some_and(|reason|reason.starts_with("verified_conflict:")),
        "can_retry": !operation.failure_reason.as_deref().is_some_and(|reason|reason.contains("; superseded by explicitly confirmed Apply ")) && matches!(operation.state.as_str(), "failed" | "reconciliation_required" | "prepared" | "writing" | "written")
    })
}

fn public_context_snapshot(snapshot: &log_inbox_core::models::ContextSnapshot) -> Value {
    let diagnostics = snapshot.payload.get("diagnostics");
    let count = |field: &str| {
        diagnostics
            .and_then(|value| value.get(field))
            .and_then(Value::as_u64)
            .unwrap_or_default()
    };
    json!({
        "id": snapshot.id,
        "snapshot_digest": snapshot.snapshot_digest,
        "created_at": snapshot.created_at,
        "resolver_version": snapshot.payload.get("resolver_version").and_then(Value::as_str),
        "used_note_count": snapshot.payload.get("used_notes").and_then(Value::as_array).map(Vec::len).unwrap_or_default(),
        "resolved_group_count": snapshot.payload.get("resolved_groups").and_then(Value::as_array).map(Vec::len).unwrap_or_default(),
        "excerpt_count": snapshot.payload.get("excerpts").and_then(Value::as_array).map(Vec::len).unwrap_or_default(),
        "diagnostics": {
            "missing_root_count": diagnostics.and_then(|value| value.get("missing_roots")).and_then(Value::as_array).map(Vec::len).unwrap_or_default(),
            "oversized_note_count": count("oversized_note_count"),
            "unreadable_note_count": count("unreadable_note_count"),
            "invalid_note_count": count("invalid_note_count"),
            "invalid_mapping_count": count("invalid_mapping_count"),
            "ambiguous_group_count": count("ambiguous_group_count"),
            "resolution_failed": diagnostics.and_then(|value| value.get("resolution_error_code")).is_some(),
        }
    })
}

async fn refocus_retry_daily_apply(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath((date, operation_id)): AxumPath<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "vault:write", true)?;
    require_cutover_for_daily_mutation(&state)?;
    if !active_refocus_workspace(&state)?.markdown_sync_enabled {
        return Err(ApiError::conflict("Markdown sync is off"));
    }
    let local_date = NaiveDate::parse_from_str(&date, "%Y-%m-%d")
        .map_err(|_| ApiError::bad_request("date must use YYYY-MM-DD"))?;
    let (profile, workspace) = active_refocus_context(&state)?;
    let _guard = state
        .apply_lock
        .lock()
        .map_err(|_| ApiError::internal("Daily Apply lock is unavailable"))?;
    let mut operation = state
        .store
        .apply_operation(&operation_id)
        .map_err(|error| ApiError::internal(error.to_string()))?
        .ok_or_else(|| ApiError::not_found("Apply operation was not found"))?;
    if operation.workspace_id != profile.id || operation.local_date != local_date {
        return Err(ApiError::not_found("Apply operation was not found"));
    }
    if operation
        .failure_reason
        .as_deref()
        .is_some_and(|reason| reason.contains("; superseded by explicitly confirmed Apply "))
    {
        return Err(ApiError::conflict(
            "this Apply journal was superseded by a fresh confirmed preview; inspect the newer operation",
        ));
    }
    if operation.state == "finalized" {
        return Ok(Json(
            json!({"operation": public_apply_operation(&operation)}),
        ));
    }
    if matches!(
        operation.state.as_str(),
        "failed" | "reconciliation_required"
    ) {
        operation = state
            .store
            .transition_apply_operation(&operation.id, &operation.state, "prepared", None)
            .map_err(|error| ApiError::conflict(error.to_string()))?;
    }
    recover_daily_apply(&state, &workspace, operation.clone())
        .map_err(|error| ApiError::conflict(error.to_string()))?;
    let operation = state
        .store
        .apply_operation(&operation.id)
        .map_err(|error| ApiError::internal(error.to_string()))?
        .ok_or_else(|| ApiError::internal("Apply operation disappeared"))?;
    Ok(Json(json!({
        "operation": public_apply_operation(&operation)
    })))
}

fn apply_operation_id(
    workspace_id: &str,
    local_date: NaiveDate,
    input: &ApplyDailyRequest,
) -> String {
    let identity = format!(
        "{workspace_id}\0{local_date}\0{}\0{}\0{}\0{}\0{}\0{}\0{}",
        input.expected_revision_id,
        input.expected_revision_content_hash,
        input.destination_path,
        input.intended_new_block_hash,
        input.expected_target_exists,
        input.expected_original_content_hash,
        input.expected_updated_content_hash
    );
    let identity = match input.expected_review_projection_hash.as_deref() {
        Some(projection) => format!("review-projection-v1\0{identity}\0{projection}"),
        None => identity,
    };
    format!("apply_{}", daily_writer::digest(identity.as_bytes()))
}

fn validate_apply_operation_approval(
    operation: &ApplyOperation,
    input: &ApplyDailyRequest,
) -> Result<(), ApiError> {
    if operation.revision_id != input.expected_revision_id
        || operation.revision_content_hash != input.expected_revision_content_hash
        || operation.destination_path != input.destination_path
        || operation.expected_old_block_hash != input.expected_old_block_hash
        || operation.intended_new_block_hash != input.intended_new_block_hash
        || operation.expected_target_exists != Some(input.expected_target_exists)
        || operation.expected_original_content_hash.as_deref()
            != Some(input.expected_original_content_hash.as_str())
        || operation.intended_updated_content_hash.as_deref()
            != Some(input.expected_updated_content_hash.as_str())
    {
        return Err(ApiError::conflict(
            "Apply approval differs from the journaled operation",
        ));
    }
    Ok(())
}

fn validate_apply_material_approval(
    material: &DailyApplyMaterial,
    input: &ApplyDailyRequest,
) -> Result<(), ApiError> {
    if input
        .expected_review_projection_hash
        .as_deref()
        .is_some_and(|expected| expected != material.review_projection_hash)
        || material.revision.id != input.expected_revision_id
        || material.revision.content_hash != input.expected_revision_content_hash
        || material.day.destination_path != input.destination_path
        || material.plan.intended_new_block_hash != input.intended_new_block_hash
        || material.target_exists != input.expected_target_exists
        || daily_writer::digest(&material.original_content) != input.expected_original_content_hash
        || daily_writer::digest(&material.plan.updated_content)
            != input.expected_updated_content_hash
    {
        return Err(ApiError::conflict(
            "the approved Daily preview changed; preview Apply again",
        ));
    }
    Ok(())
}

fn execute_daily_apply(
    state: &AppState,
    material: &DailyApplyMaterial,
    mut operation: ApplyOperation,
) -> Result<ApplyOperation, ApiError> {
    state
        .store
        .ensure_no_pending_knowledge_write(&operation.workspace_id, &operation.destination_path)
        .map_err(|error| ApiError::conflict(error.to_string()))?;
    if matches!(
        operation.state.as_str(),
        "failed" | "reconciliation_required"
    ) {
        return Err(ApiError::conflict(format!(
            "Apply operation requires attention: {}",
            operation
                .failure_reason
                .as_deref()
                .unwrap_or(operation.state.as_str())
        )));
    }
    let (_, workspace) = active_refocus_context(state)?;
    let current_file = daily_writer::read_file(workspace.directory(), &material.target)
        .map_err(|error| ApiError::internal(format!("reading Daily target failed: {error}")))?;
    let current = current_file.as_deref().unwrap_or_default();
    let Some(expected_target_exists) = operation.expected_target_exists else {
        return Err(ApiError::conflict(
            "this legacy Apply operation lacks exact file identity and requires reconciliation",
        ));
    };
    let Some(expected_original_content_hash) = operation.expected_original_content_hash.clone()
    else {
        return Err(ApiError::conflict(
            "this Apply operation has incomplete file identity and requires reconciliation",
        ));
    };
    let Some(intended_updated_content_hash) = operation.intended_updated_content_hash.clone()
    else {
        return Err(ApiError::conflict(
            "this Apply operation has incomplete file identity and requires reconciliation",
        ));
    };
    let current_hash = daily_writer::digest(current);
    let current_is_intended =
        current_file.is_some() && current_hash == intended_updated_content_hash;
    let current_block_hash = if current_file.is_none() {
        None
    } else {
        daily_writer::managed_block_hash(current, &material.day.block_id)
            .map_err(ApiError::conflict)?
    };

    if current_is_intended
        && current_block_hash.as_deref() == Some(operation.intended_new_block_hash.as_str())
    {
        if operation.state == "prepared" {
            operation = transition_apply(state, &operation, "writing", None)?;
        }
        if operation.state == "writing" {
            operation = transition_apply(state, &operation, "written", None)?;
        }
    } else if matches!(operation.state.as_str(), "prepared" | "writing") {
        if current_file.is_some() != expected_target_exists
            || current_hash != expected_original_content_hash
        {
            transition_apply(
                state,
                &operation,
                "reconciliation_required",
                Some("the Daily target changed after approval"),
            )?;
            return Err(ApiError::conflict(
                "the Daily target changed after approval; no content was overwritten",
            ));
        }
        if operation.state == "prepared" {
            operation = transition_apply(state, &operation, "writing", None)?;
        }
        let resolved = workspace
            .resolve_markdown_path(
                std::path::Path::new(&operation.destination_path),
                MarkdownPathMode::MayCreate,
            )
            .map_err(|error| ApiError::conflict(error.to_string()))?;
        if resolved != workspace.canonical_root().join(&material.target) {
            transition_apply(
                state,
                &operation,
                "reconciliation_required",
                Some("the resolved Daily destination changed before writing"),
            )?;
            return Err(ApiError::conflict(
                "the resolved Daily destination changed; no content was written",
            ));
        }
        if let Err(error) = daily_writer::write_atomically(
            workspace.directory(),
            &material.target,
            &material.plan.updated_content,
            &operation.id,
        ) {
            let after = daily_writer::read_file(workspace.directory(), &material.target)
                .ok()
                .flatten();
            let after_bytes = after.as_deref().unwrap_or_default();
            if after.is_some() && daily_writer::digest(after_bytes) == intended_updated_content_hash
            {
                let message =
                    format!("Daily target was replaced but write durability is uncertain: {error}");
                transition_apply(state, &operation, "reconciliation_required", Some(&message))?;
                return Err(ApiError::internal(message));
            } else {
                let (state_name, message) = if after.is_some() == expected_target_exists
                    && daily_writer::digest(after_bytes) == expected_original_content_hash
                {
                    ("failed", format!("atomic Daily write failed: {error}"))
                } else {
                    (
                        "reconciliation_required",
                        format!("Daily target changed during a failed write: {error}"),
                    )
                };
                transition_apply(state, &operation, state_name, Some(&message))?;
                return Err(ApiError::internal(message));
            }
        } else {
            let written = daily_writer::read_file(workspace.directory(), &material.target)
                .map_err(|error| {
                    ApiError::internal(format!("verifying Daily target failed: {error}"))
                })?
                .ok_or_else(|| ApiError::conflict("the Daily target disappeared after writing"))?;
            let written_hash = daily_writer::managed_block_hash(&written, &material.day.block_id)
                .map_err(ApiError::conflict)?;
            if daily_writer::digest(&written) != intended_updated_content_hash
                || written_hash.as_deref() != Some(operation.intended_new_block_hash.as_str())
            {
                transition_apply(
                    state,
                    &operation,
                    "reconciliation_required",
                    Some("the written Daily block did not match the approved block"),
                )?;
                return Err(ApiError::conflict(
                    "the written Daily block needs reconciliation",
                ));
            }
            operation = transition_apply(state, &operation, "written", None)?;
        }
    } else if operation.state == "written" {
        transition_apply(
            state,
            &operation,
            "reconciliation_required",
            Some("the Daily target changed after it was written"),
        )?;
        return Err(ApiError::conflict(
            "the Daily target changed before database finalization",
        ));
    }

    let finalized = state
        .store
        .finalize_apply_operation(
            &operation.id,
            &operation.revision_id,
            &operation.revision_content_hash,
        )
        .map_err(|error| ApiError::conflict(error.to_string()))?;
    cleanup_applied_pending_proposals(state, &finalized);
    Ok(finalized)
}

fn cleanup_applied_pending_proposals(state: &AppState, operation: &ApplyOperation) {
    if operation.state != "finalized" {
        return;
    }
    let Some(proposal_dir) = state.legacy_proposal_dir.as_deref() else {
        return;
    };
    let revision = match state
        .store
        .current_proposal_revision(&operation.workspace_id, operation.local_date)
    {
        Ok(Some(revision)) if revision.id == operation.revision_id => revision,
        Ok(_) => return,
        Err(error) => {
            tracing::warn!(%error, "reading applied revision for pending proposal cleanup failed");
            return;
        }
    };
    let content = match serde_json::from_value::<DailyRevisionContent>(revision.content) {
        Ok(content) => content,
        Err(error) => {
            tracing::warn!(%error, "parsing applied revision for pending proposal cleanup failed");
            return;
        }
    };
    let applied_event_ids = content
        .workstreams
        .iter()
        .flat_map(|workstream| &workstream.evidence_event_ids)
        .cloned()
        .collect::<BTreeSet<_>>();
    match migration::cleanup_applied_proposals(proposal_dir, &applied_event_ids) {
        Ok(cleaned) if cleaned > 0 => {
            tracing::info!(cleaned_files = cleaned, "removed applied pending proposals");
        }
        Ok(_) => {}
        Err(error) => tracing::warn!(%error, "pending proposal cleanup failed after Daily Apply"),
    }
}

fn transition_apply(
    state: &AppState,
    operation: &ApplyOperation,
    next_state: &str,
    reason: Option<&str>,
) -> Result<ApplyOperation, ApiError> {
    state
        .store
        .transition_apply_operation(&operation.id, &operation.state, next_state, reason)
        .map_err(|error| ApiError::conflict(error.to_string()))
}

fn recover_daily_applies(state: &AppState) {
    let (profile, workspace) = match active_refocus_context(state) {
        Ok(context) => context,
        Err(_) => return,
    };
    let operations = match state.store.list_recoverable_apply_operations(100) {
        Ok(operations) => operations,
        Err(error) => {
            tracing::error!(%error, "listing unfinished Daily Apply operations failed");
            return;
        }
    };
    for operation in operations {
        if operation.workspace_id != profile.id {
            continue;
        }
        let result = recover_daily_apply(state, &workspace, operation.clone());
        if let Err(error) = result {
            tracing::error!(operation_id = %operation.id, %error, "recovering Daily Apply operation failed");
        }
    }
    match state.store.list_finalized_apply_operations(500) {
        Ok(operations) => {
            for operation in operations {
                if operation.workspace_id == profile.id {
                    cleanup_applied_pending_proposals(state, &operation);
                }
            }
        }
        Err(error) => {
            tracing::warn!(%error, "listing finalized Daily Applies for pending cleanup failed")
        }
    }
}

fn recover_daily_apply(
    state: &AppState,
    workspace: &InspectedWorkspace,
    mut operation: ApplyOperation,
) -> anyhow::Result<()> {
    state
        .store
        .ensure_no_pending_knowledge_write(&operation.workspace_id, &operation.destination_path)?;
    let day = state
        .store
        .daily_day(&operation.workspace_id, operation.local_date)?
        .ok_or_else(|| anyhow::anyhow!("Daily day is missing"))?;
    workspace.resolve_markdown_path(
        std::path::Path::new(&operation.destination_path),
        MarkdownPathMode::MayCreate,
    )?;
    let target_path = PathBuf::from(&operation.destination_path);
    let target = target_path.as_path();
    let expected_target_exists = operation
        .expected_target_exists
        .ok_or_else(|| anyhow::anyhow!("Apply journal lacks target existence identity"))?;
    let expected_original_content_hash = operation
        .expected_original_content_hash
        .clone()
        .ok_or_else(|| anyhow::anyhow!("Apply journal lacks original content identity"))?;
    let intended_updated_content_hash = operation
        .intended_updated_content_hash
        .clone()
        .ok_or_else(|| anyhow::anyhow!("Apply journal lacks updated content identity"))?;
    let temporary_name = operation
        .temporary_name
        .clone()
        .ok_or_else(|| anyhow::anyhow!("Apply journal lacks temporary file identity"))?;
    let current = daily_writer::read_file(workspace.directory(), target)?;
    let current_bytes = current.as_deref().unwrap_or_default();
    let current_hash = daily_writer::digest(current_bytes);
    let current_block_hash = current
        .as_deref()
        .map(|bytes| daily_writer::managed_block_hash(bytes, &day.block_id))
        .transpose()
        .map_err(anyhow::Error::msg)?
        .flatten();
    let temporary = daily_writer::read_temporary(workspace.directory(), target, &temporary_name)?;

    if current.is_some()
        && current_hash == intended_updated_content_hash
        && current_block_hash.as_deref() == Some(operation.intended_new_block_hash.as_str())
    {
        if temporary.is_some() {
            daily_writer::remove_temporary(workspace.directory(), target, &temporary_name)?;
        }
        daily_writer::sync_parent(workspace.directory(), target)?;
        if operation.state == "prepared" {
            operation = state.store.transition_apply_operation(
                &operation.id,
                "prepared",
                "writing",
                None,
            )?;
        }
        if operation.state == "writing" {
            operation = state.store.transition_apply_operation(
                &operation.id,
                "writing",
                "written",
                None,
            )?;
        }
        return finalize_recovered_apply(state, &operation);
    }

    let current_is_original = current.is_some() == expected_target_exists
        && current_hash == expected_original_content_hash;
    if !current_is_original || operation.state == "written" {
        state.store.transition_apply_operation(
            &operation.id,
            &operation.state,
            "reconciliation_required",
            Some(&if current.is_some()
                && current_hash != expected_original_content_hash
                && current_hash != intended_updated_content_hash
            {
                format!("verified_conflict:{current_hash}")
            } else {
                "startup recovery found a Daily target that differs from its exact journal identity"
                    .to_owned()
            }),
        )?;
        return Ok(());
    }
    if operation.state == "prepared" {
        operation =
            state
                .store
                .transition_apply_operation(&operation.id, "prepared", "writing", None)?;
    }

    let write_result = if let Some(temporary_bytes) = temporary {
        if daily_writer::digest(&temporary_bytes) == intended_updated_content_hash {
            daily_writer::commit_temporary(workspace.directory(), target, &temporary_name)
        } else {
            daily_writer::remove_temporary(workspace.directory(), target, &temporary_name)?;
            resume_recovery_write(
                state,
                workspace,
                &operation,
                target,
                &intended_updated_content_hash,
            )
        }
    } else {
        resume_recovery_write(
            state,
            workspace,
            &operation,
            target,
            &intended_updated_content_hash,
        )
    };
    if let Err(error) = write_result {
        if error.rename_completed()
            && daily_writer::sync_parent(workspace.directory(), target).is_ok()
        {
            // An explicit retry established directory-entry durability.
        } else {
            let next_state = if error.rename_completed() {
                "reconciliation_required"
            } else {
                "failed"
            };
            state.store.transition_apply_operation(
                &operation.id,
                &operation.state,
                next_state,
                Some(&format!("startup recovery write failed {error}")),
            )?;
            return Ok(());
        }
    }

    let written = daily_writer::read_file(workspace.directory(), target)?
        .ok_or_else(|| anyhow::anyhow!("Daily target disappeared after recovery write"))?;
    let written_block =
        daily_writer::managed_block_hash(&written, &day.block_id).map_err(anyhow::Error::msg)?;
    if daily_writer::digest(&written) != intended_updated_content_hash
        || written_block.as_deref() != Some(operation.intended_new_block_hash.as_str())
    {
        state.store.transition_apply_operation(
            &operation.id,
            &operation.state,
            "reconciliation_required",
            Some("startup recovery could not verify the exact approved Daily content"),
        )?;
        return Ok(());
    }
    operation =
        state
            .store
            .transition_apply_operation(&operation.id, "writing", "written", None)?;
    finalize_recovered_apply(state, &operation)
}

fn resume_recovery_write(
    state: &AppState,
    workspace: &InspectedWorkspace,
    operation: &ApplyOperation,
    target: &Path,
    intended_updated_content_hash: &str,
) -> Result<(), daily_writer::AtomicWriteError> {
    let material = daily_apply_material(state, operation.local_date).map_err(|error| {
        daily_writer::AtomicWriteError::BeforeRename(std::io::Error::other(error.message))
    })?;
    if daily_writer::digest(&material.plan.updated_content) != intended_updated_content_hash {
        return Err(daily_writer::AtomicWriteError::BeforeRename(
            std::io::Error::other("reviewed Daily content no longer matches the journal"),
        ));
    }
    daily_writer::write_atomically(
        workspace.directory(),
        target,
        &material.plan.updated_content,
        &operation.id,
    )
}

fn finalize_recovered_apply(state: &AppState, operation: &ApplyOperation) -> anyhow::Result<()> {
    if let Err(error) = state.store.finalize_apply_operation(
        &operation.id,
        &operation.revision_id,
        &operation.revision_content_hash,
    ) {
        state.store.transition_apply_operation(
            &operation.id,
            "written",
            "reconciliation_required",
            Some(&format!(
                "Daily file is written but finalization failed: {error}"
            )),
        )?;
    } else {
        cleanup_applied_pending_proposals(state, operation);
    }
    Ok(())
}

fn daily_apply_material(
    state: &AppState,
    local_date: NaiveDate,
) -> Result<DailyApplyMaterial, ApiError> {
    let (profile, workspace) = active_refocus_context(state)?;
    let review_projection_hash = state
        .store
        .daily_review_projection_hash(&profile.id, local_date)
        .map_err(generation::database_error)?;
    if !profile.markdown_sync_enabled {
        return Err(ApiError::conflict(
            "Markdown sync is off; explicitly preview and save a destination in Settings first",
        ));
    }
    let day = state
        .store
        .daily_day(&profile.id, local_date)
        .map_err(|error| ApiError::internal(error.to_string()))?
        .ok_or_else(|| ApiError::conflict("generate a Daily candidate before previewing Apply"))?;
    let revision = state
        .store
        .current_proposal_revision(&profile.id, local_date)
        .map_err(|error| ApiError::internal(error.to_string()))?
        .ok_or_else(|| ApiError::conflict("generate a Daily candidate before previewing Apply"))?;
    if day.current_revision_id.as_deref() != Some(revision.id.as_str()) {
        return Err(ApiError::conflict(
            "the Daily candidate changed; reload before previewing Apply",
        ));
    }
    let content = serde_json::from_value::<DailyRevisionContent>(revision.content.clone())
        .map_err(|error| ApiError::internal(format!("invalid stored Daily candidate: {error}")))?;
    let manual_entries = state
        .store
        .manual_daily_entries(&profile.id, local_date)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let snapshot = match revision.snapshot_id.as_deref() {
        Some(snapshot_id) => Some(
            state
                .store
                .evidence_snapshot(snapshot_id)
                .map_err(|error| ApiError::internal(error.to_string()))?
                .ok_or_else(|| ApiError::internal("the current evidence snapshot is missing"))?,
        ),
        None => None,
    };
    let snapshot_evidence = match snapshot.as_ref() {
        Some(snapshot) => state
            .store
            .snapshot_evidence(&snapshot.id)
            .map_err(|error| ApiError::internal(error.to_string()))?,
        None => Vec::new(),
    };
    let mut live = state
        .store
        .get_events_between(day.start_utc, day.end_utc, DAILY_EVIDENCE_LIMIT)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    take_owner_notes(&mut live.events);
    if live.truncated {
        return Err(ApiError::unprocessable(
            "Daily evidence exceeds the supported 500-event Apply limit.",
        ));
    }
    let deferred_event_ids = state
        .store
        .active_daily_evidence_deferrals(&profile.id, local_date, &revision.id)
        .map_err(|error| ApiError::internal(error.to_string()))?
        .into_iter()
        .map(|deferral| deferral.event_id)
        .collect::<HashSet<_>>();
    let live_event_ids = live
        .events
        .iter()
        .filter(|event| !deferred_event_ids.contains(&event.id))
        .map(|event| event.id.as_str())
        .collect::<Vec<_>>();
    let snapshot_event_ids = snapshot
        .as_ref()
        .map(|snapshot| snapshot.event_ids.as_slice())
        .unwrap_or_default();
    let live_manual_ids = manual_entries
        .iter()
        .map(|entry| entry.id.as_str())
        .collect::<Vec<_>>();
    if has_new_automated_evidence(&live_event_ids, snapshot_event_ids)
        || !content
            .manual_entry_ids
            .iter()
            .map(String::as_str)
            .eq(live_manual_ids)
    {
        return Err(ApiError::conflict(
            "new Daily evidence or manual notes are available; regenerate before Apply",
        ));
    }
    workspace
        .resolve_markdown_path(
            std::path::Path::new(&day.destination_path),
            MarkdownPathMode::MayCreate,
        )
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    let target = PathBuf::from(&day.destination_path);
    let original = daily_writer::read_file(workspace.directory(), &target)
        .map_err(|error| ApiError::internal(format!("reading Daily target failed: {error}")))?;
    let target_exists = original.is_some();
    let original_content = original.unwrap_or_default();
    let markdown =
        llm::render_daily_revision_preview(&content, &manual_entries, &snapshot_evidence);
    let (initial_content, template_used) = if target_exists {
        (original_content.as_slice(), None)
    } else if day.template_revision.as_deref() == Some("none") {
        (&[][..], None)
    } else if let Some(template_revision) = day.template_revision.clone() {
        let template = state
            .store
            .daily_template_snapshot(&profile.id, local_date)
            .map_err(|error| ApiError::internal(error.to_string()))?
            .ok_or_else(|| ApiError::conflict("the frozen Daily template snapshot is missing"))?;
        if template.content_hash != template_revision
            || daily_writer::digest(&template.content) != template_revision
        {
            return Err(ApiError::conflict(
                "the frozen Daily template snapshot failed integrity verification",
            ));
        }
        let rendered_template = daily_writer::render_template_date(
            std::str::from_utf8(&template.content)
                .map_err(|_| ApiError::conflict("Daily template must be valid UTF-8"))?,
            local_date,
        );
        let plan = daily_writer::plan_managed_block(
            Some(rendered_template.as_bytes()),
            &day.block_id,
            &markdown,
            &format!("Daily log {local_date}"),
        )
        .map_err(ApiError::conflict)?;
        return Ok(DailyApplyMaterial {
            profile,
            day,
            revision,
            target,
            target_exists,
            template_used: Some(template.template_path),
            original_content,
            plan,
            review_projection_hash,
            review_preview_markdown: markdown,
        });
    } else {
        return Err(ApiError::conflict(
            "this legacy Daily record has no frozen template choice; regenerate it before Apply",
        ));
    };
    let plan = daily_writer::plan_managed_block(
        Some(initial_content),
        &day.block_id,
        &markdown,
        &format!("Daily log {local_date}"),
    )
    .map_err(ApiError::conflict)?;
    Ok(DailyApplyMaterial {
        profile,
        day,
        revision,
        target,
        target_exists,
        template_used,
        original_content,
        plan,
        review_projection_hash,
        review_preview_markdown: markdown,
    })
}

fn has_new_automated_evidence(live_event_ids: &[&str], snapshot_event_ids: &[String]) -> bool {
    live_event_ids
        .iter()
        .any(|event_id| !snapshot_event_ids.iter().any(|stored| stored == event_id))
}

fn ensure_refocus_daily_day(
    state: &AppState,
    profile: &WorkspaceProfile,
    workspace: &InspectedWorkspace,
    local_date: NaiveDate,
    destination_path: &str,
) -> Result<DailyDay, ApiError> {
    state
        .store
        .ensure_daily_day(local_date, destination_path, None)
        .map_err(generation::database_error)?;
    let template = match profile.template_path.as_deref() {
        Some(path) => {
            workspace
                .resolve_markdown_path(Path::new(path), MarkdownPathMode::ExistingFile)
                .map_err(|error| ApiError::bad_request(error.to_string()))?;
            let content = daily_writer::read_file(workspace.directory(), Path::new(path))
                .map_err(|error| {
                    ApiError::internal(format!("reading Daily template failed: {error}"))
                })?
                .ok_or_else(|| ApiError::conflict("the reviewed Daily template disappeared"))?;
            Some((path, content))
        }
        None => None,
    };
    state
        .store
        .freeze_daily_template(
            &profile.id,
            local_date,
            template
                .as_ref()
                .map(|(path, content)| (*path, content.as_slice())),
        )
        .map_err(generation::database_error)
}

async fn refocus_create_manual_entry(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(date): AxumPath<String>,
    Json(input): Json<ManualDailyEntryRequest>,
) -> Result<(StatusCode, Json<log_inbox_core::models::ManualDailyEntry>), ApiError> {
    authorize_refocus(&state, &headers, "review:write", true)?;
    let local_date = NaiveDate::parse_from_str(&date, "%Y-%m-%d")
        .map_err(|_| ApiError::bad_request("date must use YYYY-MM-DD"))?;
    let (profile, workspace) = active_refocus_context(&state)?;
    let frozen_day = state
        .store
        .daily_day(&profile.id, local_date)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let window = effective_daily_window(local_date, &profile, frozen_day.as_ref())
        .map_err(ApiError::bad_request)?;
    ensure_refocus_daily_day(
        &state,
        &profile,
        &workspace,
        local_date,
        &window.destination_path,
    )?;
    let entry = state
        .store
        .create_manual_daily_entry(&profile.id, local_date, &input.text, &input.references)
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    Ok((StatusCode::CREATED, Json(entry)))
}

async fn refocus_delete_manual_entry(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath((date, entry_id)): AxumPath<(String, String)>,
) -> Result<StatusCode, ApiError> {
    authorize_refocus(&state, &headers, "review:write", true)?;
    let local_date = NaiveDate::parse_from_str(&date, "%Y-%m-%d")
        .map_err(|_| ApiError::bad_request("date must use YYYY-MM-DD"))?;
    let (profile, _) = active_refocus_context(&state)?;
    state
        .store
        .delete_manual_daily_entry(&profile.id, local_date, &entry_id)
        .map_err(|error| ApiError::not_found(error.to_string()))?;
    Ok(StatusCode::NO_CONTENT)
}

async fn refocus_create_activity_record(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(date): AxumPath<String>,
) -> Result<(StatusCode, Json<ProposalRevision>), ApiError> {
    authorize_refocus(&state, &headers, "draft:generate", true)?;
    let date = NaiveDate::parse_from_str(&date, "%Y-%m-%d")
        .map_err(|_| ApiError::bad_request("date must use YYYY-MM-DD"))?;
    let _guard = state
        .daily_generation_lock
        .try_lock()
        .map_err(|_| ApiError::conflict("A draft is being prepared. Wait or cancel it first."))?;
    Ok((
        StatusCode::CREATED,
        Json(create_activity_record(&state, date)?),
    ))
}

fn create_activity_record(state: &AppState, date: NaiveDate) -> Result<ProposalRevision, ApiError> {
    require_cutover_for_daily_mutation(state)?;
    let (profile, workspace) = active_refocus_context(state)?;
    if state
        .store
        .current_proposal_revision(&profile.id, date)
        .map_err(generation::database_error)?
        .is_some()
    {
        return Err(ApiError::conflict(
            "This day already has a draft. It has not been replaced.",
        ));
    }
    let day = state
        .store
        .daily_day(&profile.id, date)
        .map_err(generation::database_error)?;
    if state
        .store
        .day_has_expired_snapshot_evidence(&profile.id, date)
        .map_err(generation::database_error)?
    {
        return Err(ApiError::conflict(
            "Some activity from a previous attempt has expired. A partial activity record cannot replace it.",
        ));
    }
    if day
        .as_ref()
        .is_some_and(|day| day.review_status == "dismissed")
    {
        return Err(ApiError::conflict(
            "Reopen this day before creating an activity record.",
        ));
    }
    let window =
        effective_daily_window(date, &profile, day.as_ref()).map_err(ApiError::bad_request)?;
    ensure_refocus_daily_day(state, &profile, &workspace, date, &window.destination_path)?;
    let mut evidence = state
        .store
        .get_events_between(window.start_utc, window.end_utc, DAILY_EVIDENCE_LIMIT)
        .map_err(generation::database_error)?;
    take_owner_notes(&mut evidence.events);
    state
        .store
        .apply_event_metadata_overrides(&profile.id, &mut evidence.events)
        .map_err(generation::database_error)?;
    if evidence.truncated {
        return Err(ApiError::unprocessable(
            "This day exceeds the 500-event limit. No partial activity record was created.",
        ));
    }
    let manual = state
        .store
        .manual_daily_entries(&profile.id, date)
        .map_err(generation::database_error)?;
    if evidence.events.is_empty() && manual.is_empty() {
        return Err(ApiError::conflict(
            "This day has no activity or manual notes.",
        ));
    }
    let ids = evidence
        .events
        .iter()
        .map(|event| event.id.clone())
        .collect::<Vec<_>>();
    let snapshot = if ids.is_empty() {
        None
    } else {
        Some(
            state
                .store
                .create_evidence_snapshot(&profile.id, date, &ids)
                .map_err(generation::database_error)?,
        )
    };
    let content = serde_json::to_value(llm::activity_record(
        &evidence.events,
        manual.into_iter().map(|entry| entry.id).collect(),
    ))
    .map_err(|error| ApiError::internal(error.to_string()))?;
    state
        .store
        .create_generated_revision_if_current(
            &profile.id,
            date,
            snapshot.as_ref().map(|snapshot| snapshot.id.as_str()),
            None,
            "structured_edit",
            &content,
            None,
        )
        .map_err(generation::database_error)
}

async fn refocus_generate_daily(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(date): AxumPath<String>,
    input: Option<Json<GenerateDailyRequest>>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    authorize_refocus(&state, &headers, "draft:generate", true)?;
    let local_date = NaiveDate::parse_from_str(&date, "%Y-%m-%d")
        .map_err(|_| ApiError::bad_request("date must use YYYY-MM-DD"))?;
    let input = input.map(|Json(input)| input).unwrap_or_default();
    if input.reference_mode == generation::ReferenceMode::None && input.context_exclusions.is_some()
    {
        return Err(ApiError::bad_request(
            "Reference exclusions cannot be combined with reference_mode none.",
        ));
    }
    let context_adjustments = match (input.expected_revision_id, input.context_exclusions) {
        (Some(expected_revision_id), Some(exclusions)) => Some((
            expected_revision_id,
            validate_requested_context_exclusions(exclusions)?,
        )),
        (None, None) => None,
        _ => {
            return Err(ApiError::bad_request(
                "expected_revision_id and context_exclusions must be provided together",
            ));
        }
    };
    let guard = state
        .daily_generation_lock
        .clone()
        .try_lock_owned()
        .map_err(|_| {
            ApiError::conflict(
                "generation_busy: Another draft is being prepared. Wait or cancel it first.",
            )
        })?;
    let inherited_mode = if context_adjustments.is_some() {
        let profile = active_refocus_workspace(&state)?;
        let revision = state
            .store
            .current_proposal_revision(&profile.id, local_date)
            .map_err(generation::database_error)?;
        revision
            .map(|revision| revision_preparation_mode(&state, &revision.id))
            .transpose()?
    } else {
        None
    };
    let mode = inherited_mode
        .or(input.preparation_mode)
        .unwrap_or_default();
    if inherited_mode.is_some_and(|inherited| {
        input
            .preparation_mode
            .is_some_and(|requested| requested != inherited)
    }) {
        return Err(ApiError::bad_request(
            "Reference adjustments must preserve the candidate preparation mode.",
        ));
    }
    if mode == llm::PreparationMode::SourceBased
        && (input.connection_id.is_some() || input.model.is_some())
    {
        return Err(ApiError::bad_request(
            "Source-based preparation does not accept a model selection.",
        ));
    }
    let selected = if mode == llm::PreparationMode::Semantic {
        generation::resolve_for_day(
            &state,
            local_date,
            input.connection_id.as_deref(),
            input.model.as_deref(),
        )
        .await?
    } else {
        None
    };
    let (mut attempt, mut value) =
        generation::begin_with_references(&state, local_date, "manual", input.reference_mode)?;
    attempt.preparation_mode = mode;
    attempt.preparation_mode_explicit = input.preparation_mode.is_some();
    attempt.capture_model(selected)?;
    value["model_selection"] = attempt.model_provenance();
    tokio::spawn(async move {
        if let Err(error) = generation::run(
            &state,
            local_date,
            input.replace_edited,
            context_adjustments,
            attempt,
            guard,
        )
        .await
        {
            tracing::warn!(status = %error.status, "Daily generation ended without a candidate");
        }
    });
    Ok((StatusCode::ACCEPTED, Json(json!({"attempt": value}))))
}

fn revision_preparation_mode(
    state: &AppState,
    revision_id: &str,
) -> Result<llm::PreparationMode, ApiError> {
    let provenance = state
        .store
        .generation_revision_provenance(revision_id)
        .map_err(generation::database_error)?;
    Ok(provenance
        .as_ref()
        .and_then(|value| value.get("preparation_mode"))
        .cloned()
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or(llm::PreparationMode::Semantic))
}

async fn generate_context_comparison_arms_mode(
    mode: llm::PreparationMode,
    config: Option<&llm::LlmConfig>,
    context_snapshot: &log_inbox_core::models::ContextSnapshot,
    destination_path: &str,
    events: Vec<log_inbox_core::models::StoredLogEvent>,
    manual_entry_ids: Vec<String>,
) -> Result<(DailyRevisionContent, DailyRevisionContent), ApiError> {
    preflight_reference_context(&context_snapshot.payload)?;
    let mut with_context = knowledge::vault_context_from_snapshot(&context_snapshot.payload)
        .map_err(ApiError::conflict)?;
    if context_snapshot
        .payload
        .get("excerpts")
        .and_then(Value::as_array)
        .is_some_and(|excerpts| !excerpts.is_empty())
        && mode == llm::PreparationMode::Semantic
        && !config.is_some_and(llm::knowledge_text_stays_local)
    {
        return Err(ApiError::conflict(
            "this comparison contains frozen note excerpts and requires a local model",
        ));
    }
    if let Some(context) = with_context.as_object_mut() {
        context.insert(
            "daily_note".to_owned(),
            Value::String(destination_path.to_owned()),
        );
        context.insert(
            "link_context_revision".to_owned(),
            Value::String(context_snapshot.snapshot_digest.clone()),
        );
    }
    let without_context = json!({
        "candidate_notes": [],
        "workstream_links": {},
        "group_aliases": {},
        "daily_note": destination_path,
        "knowledge": {
            "resolver_version": "none",
            "context_is_background_only": true,
            "excerpts": [],
            "workstream_excerpts": {}
        }
    });
    let task = Some(
        "Create a concise, evidence-backed daily engineering record. Preserve distinct outcomes, decisions, trade-offs, validation, blockers, and follow-up."
            .to_owned(),
    );
    if mode == llm::PreparationMode::SourceBased {
        let mut payload = context_snapshot.payload.clone();
        knowledge::normalize_source_based_resolution(&mut with_context, &mut payload, &events)
            .map_err(ApiError::invalid_references)?;
    }
    let with_args = llm::SuggestMarkdownSummaryArgs {
        vault_context: with_context,
        mode: "daily-consolidation".to_owned(),
        task: task.clone(),
    };
    let without_args = llm::SuggestMarkdownSummaryArgs {
        vault_context: without_context,
        mode: "daily-consolidation".to_owned(),
        task,
    };
    let (with_proposal, without_proposal) = if mode == llm::PreparationMode::SourceBased {
        let ledger = llm::prepare_source_based_ledger(&events).map_err(ApiError::unprocessable)?;
        let with = llm::compose_source_based_prepared_summary(
            with_args.clone(),
            events.clone(),
            &ledger,
            |_, _, _| Ok(()),
        )
        .await
        .map_err(ApiError::unprocessable)?;
        let without = llm::compose_source_based_prepared_summary(
            without_args.clone(),
            events,
            &ledger,
            |_, _, _| Ok(()),
        )
        .await
        .map_err(ApiError::unprocessable)?;
        (with, without)
    } else {
        let with = llm::generate_automated_daily_summary(config, with_args.clone(), events.clone())
            .await
            .map_err(ApiError::unprocessable)?;
        let without = llm::generate_automated_daily_summary(config, without_args.clone(), events)
            .await
            .map_err(ApiError::unprocessable)?;
        (with, without)
    };
    let with_draft = with_proposal
        .structured_draft
        .ok_or_else(|| ApiError::internal("comparison generator omitted structured content"))?;
    let without_draft = without_proposal
        .structured_draft
        .ok_or_else(|| ApiError::internal("comparison generator omitted structured content"))?;
    Ok((
        llm::daily_revision_content(with_draft, manual_entry_ids.clone(), &with_args),
        llm::daily_revision_content(without_draft, manual_entry_ids, &without_args),
    ))
}

fn public_context_comparison(
    state: &AppState,
    comparison: &ContextComparison,
) -> Result<Value, ApiError> {
    let manual_entries = state
        .store
        .manual_daily_entries(&comparison.workspace_id, comparison.local_date)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let evidence = state
        .store
        .snapshot_evidence(&comparison.snapshot_id)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let mut output = json!({
        "id": comparison.id,
        "source_revision_id": comparison.source_revision_id,
        "state": comparison.state,
        "created_at": comparison.created_at,
        "arms": [
            {
                "id": "a",
                "preview_markdown": llm::render_daily_revision_preview(
                    &comparison.arm_a_content,
                    &manual_entries,
                    &evidence,
                )
            },
            {
                "id": "b",
                "preview_markdown": llm::render_daily_revision_preview(
                    &comparison.arm_b_content,
                    &manual_entries,
                    &evidence,
                )
            }
        ]
    });
    if let Some(kind) = comparison.arm_a_kind.as_deref() {
        let (a, b) = if kind == "context" {
            ("with_context", "without_context")
        } else {
            ("without_context", "with_context")
        };
        output["assignment"] = json!({"a": a, "b": b});
    }
    if let Some(decision) = comparison.decision.as_ref() {
        output["decision"] = serde_json::to_value(decision)
            .map_err(|error| ApiError::internal(error.to_string()))?;
    }
    Ok(output)
}

async fn refocus_start_context_comparison(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(date): AxumPath<String>,
    Json(input): Json<StartContextComparisonRequest>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "draft:generate", true)?;
    require_cutover_for_daily_mutation(&state)?;
    let local_date = NaiveDate::parse_from_str(&date, "%Y-%m-%d")
        .map_err(|_| ApiError::bad_request("date must use YYYY-MM-DD"))?;
    let _generation_guard = state
        .daily_generation_lock
        .try_lock()
        .map_err(|_| ApiError::conflict("generation_busy: Another draft is being prepared."))?;
    let profile = active_refocus_workspace(&state)?;
    let day = state
        .store
        .daily_day(&profile.id, local_date)
        .map_err(|error| ApiError::internal(error.to_string()))?
        .ok_or_else(|| ApiError::conflict("generate a Daily candidate before comparing it"))?;
    let revision = state
        .store
        .current_proposal_revision(&profile.id, local_date)
        .map_err(|error| ApiError::internal(error.to_string()))?
        .ok_or_else(|| ApiError::conflict("generate a Daily candidate before comparing it"))?;
    if revision.id != input.expected_revision_id {
        return Err(ApiError::conflict(
            "the Daily candidate changed; start the comparison again",
        ));
    }
    if day.review_status != "in_review"
        || day.freshness != "current"
        || !matches!(revision.origin.as_str(), "generated" | "regenerated")
    {
        return Err(ApiError::conflict(
            "only a current, unedited Daily candidate can be compared",
        ));
    }
    let context_snapshot = state
        .store
        .proposal_context_snapshot(&revision.id)
        .map_err(|error| ApiError::internal(error.to_string()))?
        .ok_or_else(|| ApiError::conflict("this candidate did not use Knowledge context"))?;
    if context_snapshot
        .payload
        .get("used_notes")
        .and_then(Value::as_array)
        .is_none_or(Vec::is_empty)
    {
        return Err(ApiError::conflict(
            "this candidate has no matched Knowledge notes to compare",
        ));
    }
    if let Some(existing) = state
        .store
        .context_comparison_for_revision(&revision.id)
        .map_err(|error| ApiError::internal(error.to_string()))?
    {
        if input.connection_id.is_some() || input.model.is_some() {
            let provenance = state
                .store
                .generation_comparison_provenance(&existing.id)
                .map_err(generation::database_error)?;
            if provenance
                .as_ref()
                .and_then(|v| v.get("connection_id"))
                .and_then(Value::as_str)
                != input.connection_id.as_deref()
                || provenance
                    .as_ref()
                    .and_then(|v| v.get("model"))
                    .and_then(Value::as_str)
                    != input.model.as_deref()
            {
                return Err(ApiError::conflict(
                    "This comparison already uses a frozen model selection. Finish it before starting a different comparison.",
                ));
            }
        }
        return public_context_comparison(&state, &existing).map(Json);
    }
    let snapshot_id = revision
        .snapshot_id
        .as_deref()
        .ok_or_else(|| ApiError::conflict("this candidate has no automated evidence"))?;
    let snapshot = state
        .store
        .evidence_snapshot(snapshot_id)
        .map_err(|error| ApiError::internal(error.to_string()))?
        .ok_or_else(|| ApiError::internal("the candidate evidence snapshot is missing"))?;
    let snapshot_evidence = state
        .store
        .snapshot_evidence(snapshot_id)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    if snapshot_evidence.iter().any(|item| !item.available) {
        return Err(ApiError::conflict(
            "source evidence expired, so a fair comparison can no longer be generated",
        ));
    }
    let source_content = serde_json::from_value::<DailyRevisionContent>(revision.content.clone())
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let events = state
        .store
        .get_events_by_ids(&snapshot.event_ids)
        .map_err(|error| ApiError::conflict(error.to_string()))?;
    let mode = revision_preparation_mode(&state, &revision.id)?;
    if mode == llm::PreparationMode::SourceBased
        && (input.connection_id.is_some() || input.model.is_some())
    {
        return Err(ApiError::bad_request(
            "Source-based comparison does not accept a model selection.",
        ));
    }
    let selected = if mode == llm::PreparationMode::Semantic {
        Some(
            providers::resolve(
                &state,
                &profile.id,
                input.connection_id.as_deref(),
                input.model.as_deref(),
            )
            .await?
            .ok_or_else(|| {
                ApiError::unprocessable("Daily comparison requires a configured model")
            })?,
        )
    } else {
        None
    };
    let config = selected.as_ref().map(|model| model.config.clone());
    let (mut attempt, _) = generation::begin(&state, local_date, "comparison")?;
    attempt.preparation_mode = mode;
    attempt.capture_model(selected)?;
    attempt.stage(
        if attempt.preparation_mode == llm::PreparationMode::SourceBased {
            "preparing_sources"
        } else {
            "requesting_model"
        },
    )?;
    let result = async {
    let (context_content, without_context_content) = tokio::select! {
        biased;
        _ = attempt.cancel.changed() => Err(ApiError::unprocessable("Generation canceled.")),
        _ = tokio::time::sleep_until(attempt.deadline) => Err(ApiError::unprocessable("Generation timed out.")),
        result = generate_context_comparison_arms_mode(
        mode,
        config.as_ref(),
        &context_snapshot,
        &day.destination_path,
        events,
        source_content.manual_entry_ids,
        ) => result,
    }?;
    attempt.stage("saving")?;
    let comparison = state
        .store
        .create_context_comparison_with_provenance(
            &profile.id,
            local_date,
            &revision.id,
            &context_content,
            &without_context_content,
            attempt.model_provenance()["fingerprint"].as_str().expect("attempt fingerprint"),
            &llm::daily_generation_contract_digest(),
            &attempt.model_provenance(),
        )
        .map_err(|error| ApiError::conflict(error.to_string()))?;
    public_context_comparison(&state, &comparison).map(Json)
    }.await;
    attempt.finish(&result)?;
    result
}

async fn refocus_decide_context_comparison(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath((date, comparison_id)): AxumPath<(String, String)>,
    Json(input): Json<DecideContextComparisonRequest>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "review:write", true)?;
    require_cutover_for_daily_mutation(&state)?;
    let local_date = NaiveDate::parse_from_str(&date, "%Y-%m-%d")
        .map_err(|_| ApiError::bad_request("date must use YYYY-MM-DD"))?;
    let profile = active_refocus_workspace(&state)?;
    let comparison = state
        .store
        .context_comparison_for_revision(&input.expected_revision_id)
        .map_err(|error| ApiError::internal(error.to_string()))?
        .filter(|comparison| {
            comparison.id == comparison_id
                && comparison.workspace_id == profile.id
                && comparison.local_date == local_date
        })
        .ok_or_else(|| ApiError::not_found("Daily context comparison was not found"))?;
    let decided = state
        .store
        .decide_context_comparison(
            &comparison.id,
            &input.expected_revision_id,
            &input.continue_with,
            &input.usefulness,
            &input.less_editing,
            input.note.as_deref(),
        )
        .map_err(|error| ApiError::conflict(error.to_string()))?;
    public_context_comparison(&state, &decided).map(Json)
}

fn validate_requested_context_exclusions(
    exclusions: Vec<KnowledgeExcerptExclusionRequest>,
) -> Result<BTreeSet<(String, String)>, ApiError> {
    if exclusions.len() > 64 {
        return Err(ApiError::bad_request(
            "context_exclusions cannot contain more than 64 entries",
        ));
    }
    let mut validated = BTreeSet::new();
    for exclusion in exclusions {
        if exclusion.workstream_id.trim() != exclusion.workstream_id
            || exclusion.workstream_id.is_empty()
            || exclusion.workstream_id.len() > 512
            || exclusion.note_path.trim() != exclusion.note_path
            || exclusion.note_path.is_empty()
            || exclusion.note_path.len() > 511
        {
            return Err(ApiError::bad_request("invalid Knowledge excerpt exclusion"));
        }
        if !validated.insert((exclusion.workstream_id, exclusion.note_path)) {
            return Err(ApiError::bad_request(
                "duplicate Knowledge excerpt exclusion",
            ));
        }
    }
    Ok(validated)
}

fn frozen_context_exclusions(
    snapshot: Option<&log_inbox_core::models::ContextSnapshot>,
) -> BTreeSet<(String, String)> {
    snapshot
        .and_then(|snapshot| snapshot.payload.get("applied_exclusions"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|exclusion| {
            Some((
                exclusion.get("workstream_id")?.as_str()?.to_owned(),
                exclusion.get("note_path")?.as_str()?.to_owned(),
            ))
        })
        .collect()
}

fn without_references_payload(workspace: &InspectedWorkspace) -> Value {
    json!({"schema_version":1,"resolver_version":"none","reference_mode":"none","root_binding":workspace.root_binding(),"workstream_links":{},"workstream_evidence":{},"diagnostics":{}})
}

fn preflight_reference_context(payload: &Value) -> Result<(), ApiError> {
    log_inbox_core::validate_context_snapshot_payload(payload).map_err(|error| {
        ApiError::invalid_references(reference_resolution_message(&error.to_string()))
    })?;
    knowledge::context_snapshot_digest(payload)
        .map_err(|error| ApiError::invalid_references(reference_resolution_message(&error)))?;
    Ok(())
}

#[cfg(test)]
async fn generate_daily_candidate(
    state: &AppState,
    local_date: NaiveDate,
    replace_edited: bool,
    requested_context_adjustments: Option<(String, BTreeSet<(String, String)>)>,
) -> Result<ProposalRevision, ApiError> {
    let guard = state
        .daily_generation_lock
        .clone()
        .try_lock_owned()
        .map_err(|_| ApiError::conflict("generation_busy: Another draft is being prepared."))?;
    let (mut attempt, _) = generation::begin(state, local_date, "scheduled")?;
    attempt.preparation_mode = llm::PreparationMode::Semantic;
    generation::run(
        state,
        local_date,
        replace_edited,
        requested_context_adjustments,
        attempt,
        guard,
    )
    .await
}

async fn generate_daily_candidate_inner(
    state: &AppState,
    local_date: NaiveDate,
    replace_edited: bool,
    requested_context_adjustments: Option<(String, BTreeSet<(String, String)>)>,
    attempt: &mut generation::Attempt,
) -> Result<ProposalRevision, ApiError> {
    require_cutover_for_daily_mutation(state)?;
    let (profile, workspace) = active_refocus_context(state)?;
    if profile.id != attempt.workspace_id {
        return Err(ApiError::conflict(
            "The active workspace changed before generation started.",
        ));
    }
    let frozen_day = state
        .store
        .daily_day(&profile.id, local_date)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    if frozen_day
        .as_ref()
        .is_some_and(|day| day.review_status == "dismissed")
    {
        return Err(ApiError::conflict(
            "Reopen this dismissed day before generating another candidate.",
        ));
    }
    let window = effective_daily_window(local_date, &profile, frozen_day.as_ref())
        .map_err(ApiError::bad_request)?;
    ensure_refocus_daily_day(
        state,
        &profile,
        &workspace,
        local_date,
        &window.destination_path,
    )?;
    let mut evidence = state
        .store
        .get_events_between(window.start_utc, window.end_utc, DAILY_EVIDENCE_LIMIT)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    // Notes typed in by the owner feed the draft as "My notes", not as evidence.
    take_owner_notes(&mut evidence.events);
    state
        .store
        .apply_event_metadata_overrides(&profile.id, &mut evidence.events)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    if evidence.truncated {
        return Err(ApiError::unprocessable(
            "Daily evidence exceeds the supported 500-event preview limit.",
        ));
    }
    let manual_entry_ids = state
        .store
        .manual_daily_entries(&profile.id, local_date)
        .map_err(|error| ApiError::internal(error.to_string()))?
        .into_iter()
        .map(|entry| entry.id)
        .collect::<Vec<_>>();
    let current = state
        .store
        .current_proposal_revision(&profile.id, local_date)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    if let Some((expected_revision_id, _)) = requested_context_adjustments.as_ref()
        && current.as_ref().map(|revision| revision.id.as_str())
            != Some(expected_revision_id.as_str())
    {
        return Err(ApiError::conflict(
            "the Daily candidate changed; review its frozen Knowledge context again",
        ));
    }
    let previous_provenance = current
        .as_ref()
        .map(|r| state.store.generation_revision_provenance(&r.id))
        .transpose()
        .map_err(generation::database_error)?
        .flatten();
    let mode_changed = current.as_ref().is_some_and(|_| {
        previous_provenance
            .as_ref()
            .and_then(|p| p.get("preparation_mode"))
            .cloned()
            .and_then(|v| serde_json::from_value::<llm::PreparationMode>(v).ok())
            .unwrap_or(llm::PreparationMode::Semantic)
            != attempt.preparation_mode
    });
    let model_changed = (attempt.preparation_mode == llm::PreparationMode::SourceBased
        || attempt.model.is_some())
        && previous_provenance
            .as_ref()
            .and_then(|p| p.get("fingerprint"))
            .is_some_and(|previous| {
                Some(previous) != attempt.model_provenance().get("fingerprint")
            });
    if let Some(current) = current.as_ref() {
        if current
            .content
            .get("schema_version")
            .and_then(Value::as_u64)
            == Some(2)
            && !replace_edited
        {
            return Err(ApiError::conflict(
                "Confirm replacement before preparing a structured draft from this activity record.",
            ));
        }
        let deferred_event_ids = state
            .store
            .active_daily_evidence_deferrals(&profile.id, local_date, &current.id)
            .map_err(|error| ApiError::internal(error.to_string()))?
            .into_iter()
            .map(|deferral| deferral.event_id)
            .collect::<HashSet<_>>();
        evidence
            .events
            .retain(|event| !deferred_event_ids.contains(&event.id));
    }

    if let Some(current) = current.as_ref()
        && let Some(snapshot_id) = current.snapshot_id.as_deref()
    {
        let snapshot = state
            .store
            .evidence_snapshot(snapshot_id)
            .map_err(|error| ApiError::internal(error.to_string()))?
            .ok_or_else(|| ApiError::internal("the current evidence snapshot is missing"))?;
        let snapshot_evidence = state
            .store
            .snapshot_evidence(snapshot_id)
            .map_err(|error| ApiError::internal(error.to_string()))?;
        if snapshot_evidence.iter().any(|item| !item.available) {
            // A prompt-contract upgrade invalidates live reuse, but does not change
            // the captured provider/model for a safe manual-only amendment.
            let selection_changed = (mode_changed && attempt.preparation_mode_explicit)
                || (!mode_changed
                    && attempt.preparation_mode == llm::PreparationMode::Semantic
                    && model_changed
                    && !attempt.model.as_ref().is_some_and(|model| {
                        previous_provenance
                            .as_ref()
                            .and_then(|value| {
                                value
                                    .get("configuration_digest")
                                    .or_else(|| value.get("fingerprint"))
                            })
                            .and_then(Value::as_str)
                            .is_some_and(|fingerprint| {
                                fingerprint == model.fingerprint
                                    || llm::generation_configuration_matches_legacy_contract(
                                        &model.config,
                                        fingerprint,
                                    )
                            })
                    }));
            if selection_changed
                || requested_context_adjustments.is_some()
                || attempt.reference_mode == generation::ReferenceMode::None
            {
                return Err(ApiError::conflict(
                    "Source evidence for this candidate has expired, so its Knowledge context cannot be regenerated safely. The current revision is preserved.",
                ));
            }
            let mut content =
                serde_json::from_value::<DailyRevisionContent>(current.content.clone())
                    .map_err(|error| ApiError::internal(error.to_string()))?;
            let live_event_ids = evidence
                .events
                .iter()
                .map(|event| event.id.as_str())
                .collect::<Vec<_>>();
            let has_new_evidence = has_new_automated_evidence(&live_event_ids, &snapshot.event_ids);
            if !has_new_evidence && content.manual_entry_ids == manual_entry_ids {
                attempt.stage("saving")?;
                return Ok(current.clone());
            }
            if !has_new_evidence {
                content.manual_entry_ids = manual_entry_ids;
                let content = serde_json::to_value(content)
                    .map_err(|error| ApiError::internal(error.to_string()))?;
                let context_snapshot = state
                    .store
                    .proposal_context_snapshot(&current.id)
                    .map_err(|error| ApiError::internal(error.to_string()))?;
                attempt.stage("saving")?;
                return attempt.save(|| {
                    state.store.create_generated_revision_if_current(
                        &profile.id,
                        local_date,
                        Some(snapshot_id),
                        context_snapshot
                            .as_ref()
                            .map(|snapshot| snapshot.id.as_str()),
                        "structured_edit",
                        &content,
                        Some(&current.id),
                    )
                });
            }
            return Err(ApiError::conflict(
                "Some source evidence for this candidate has expired. Log Inbox will not replace a complete reviewed record from partial evidence. The existing revision is preserved; restore the missing source evidence before regenerating.",
            ));
        }
    }

    if evidence.events.is_empty() {
        if requested_context_adjustments.is_some() {
            return Err(ApiError::bad_request(
                "Knowledge excerpt adjustments require automated evidence",
            ));
        }
        if manual_entry_ids.is_empty() {
            return Err(ApiError::conflict(
                "This day has no evidence or manual notes.",
            ));
        }
        let content = serde_json::to_value(DailyRevisionContent {
            recap: None,
            schema_version: 1,
            workstreams: Vec::new(),
            manual_entry_ids,
            open_questions: Vec::new(),
        })
        .map_err(|error| ApiError::internal(error.to_string()))?;
        if let Some(current) = current
            .as_ref()
            .filter(|current| current.snapshot_id.is_none() && current.content == content)
        {
            let snapshot = state
                .store
                .proposal_context_snapshot(&current.id)
                .map_err(|e| ApiError::internal(e.to_string()))?;
            let saved_mode = snapshot
                .as_ref()
                .and_then(|s| s.payload.get("reference_mode"))
                .and_then(Value::as_str)
                .unwrap_or("configured");
            if saved_mode == attempt.reference_mode.as_str() {
                attempt.stage("saving")?;
                return Ok(current.clone());
            }
        }
        attempt.stage("saving")?;
        let context = if attempt.reference_mode == generation::ReferenceMode::None {
            Some(attempt.save(|| {
                state.store.create_context_snapshot(
                    &profile.id,
                    local_date,
                    &without_references_payload(&workspace),
                )
            })?)
        } else {
            None
        };
        let revision = attempt.save(|| {
            state.store.create_generated_revision_if_current(
                &profile.id,
                local_date,
                None,
                context.as_ref().map(|snapshot| snapshot.id.as_str()),
                "manual",
                &content,
                current.as_ref().map(|r| r.id.as_str()),
            )
        })?;
        return Ok(revision);
    }

    let event_ids = evidence
        .events
        .iter()
        .map(|event| event.id.clone())
        .collect::<Vec<_>>();
    let snapshot = attempt.save(|| {
        state
            .store
            .create_evidence_snapshot(&profile.id, local_date, &event_ids)
    })?;
    let collections = if attempt.reference_mode == generation::ReferenceMode::None {
        Vec::new()
    } else {
        state
            .store
            .list_knowledge_collections(&profile.id)
            .map_err(|error| ApiError::internal(error.to_string()))?
    };
    let mappings = if attempt.reference_mode == generation::ReferenceMode::None {
        Vec::new()
    } else {
        state
            .store
            .list_context_mappings(&profile.id)
            .map_err(|error| ApiError::internal(error.to_string()))?
    };
    let current_context_snapshot = match current.as_ref() {
        Some(revision) => state
            .store
            .proposal_context_snapshot(&revision.id)
            .map_err(|error| ApiError::internal(error.to_string()))?,
        None => None,
    };
    let context_adjustment_requested = requested_context_adjustments.is_some();
    let context_exclusions = if attempt.reference_mode == generation::ReferenceMode::None {
        BTreeSet::new()
    } else {
        requested_context_adjustments
            .map(|(_, exclusions)| exclusions)
            .unwrap_or_else(|| frozen_context_exclusions(current_context_snapshot.as_ref()))
    };
    let selected_model_is_local = attempt
        .model
        .as_ref()
        .map(|m| &m.config)
        .is_some_and(llm::knowledge_text_stays_local);
    if context_adjustment_requested
        && !selected_model_is_local
        && attempt.preparation_mode == llm::PreparationMode::Semantic
    {
        return Err(ApiError::conflict(
            "Reference-note excerpt adjustments require a local model. Use ordinary generation for an external activity-only draft.",
        ));
    }
    let (mut desired_context_payload, mut vault_context) = if attempt.reference_mode
        == generation::ReferenceMode::None
    {
        (
            Some(without_references_payload(&workspace)),
            json!({"candidate_notes":[],"workstream_links":{},"group_aliases":{}}),
        )
    } else {
        match knowledge::resolve_knowledge_with_adjustments(
            &workspace,
            &collections,
            &mappings,
            &evidence.events,
            selected_model_is_local && attempt.preparation_mode == llm::PreparationMode::Semantic,
            &context_exclusions,
        ) {
            Ok(Some(resolution)) => (Some(resolution.snapshot_payload), resolution.vault_context),
            Ok(None) if context_adjustment_requested => {
                return Err(ApiError::conflict(
                    "Knowledge is no longer available for this candidate; review its context again",
                ));
            }
            Ok(None) => (
                None,
                json!({
                    "candidate_notes": [],
                    "workstream_links": {}
                }),
            ),
            Err(error) => {
                return Err(ApiError::invalid_references(reference_resolution_message(
                    &error,
                )));
            }
        }
    };
    let payload = desired_context_payload.get_or_insert_with(|| json!({"schema_version":1,"resolver_version":"none","root_binding":workspace.root_binding(),"workstream_links":{},"workstream_evidence":{},"diagnostics":{}}));
    if attempt.preparation_mode == llm::PreparationMode::SourceBased {
        knowledge::normalize_source_based_resolution(&mut vault_context, payload, &evidence.events)
            .map_err(ApiError::invalid_references)?;
    }
    payload["preparation_mode"] = json!(attempt.preparation_mode);
    payload["generation_model"] = attempt.model_provenance();
    payload["generation_contract"] = Value::String(llm::daily_generation_contract_digest());
    payload["reference_mode"] = Value::String(attempt.reference_mode.as_str().to_owned());
    if let Some(payload) = desired_context_payload.as_ref() {
        preflight_reference_context(payload)?;
    }
    let desired_context_digest = desired_context_payload
        .as_ref()
        .map(knowledge::context_snapshot_digest)
        .transpose()
        .map_err(ApiError::unprocessable)?;
    let context_is_current = current_context_snapshot
        .as_ref()
        .map(|snapshot| snapshot.snapshot_digest.as_str())
        == desired_context_digest.as_deref();
    if let Some(current) = current.as_ref()
        && current.snapshot_id.as_deref() == Some(snapshot.id.as_str())
        && context_is_current
        && !model_changed
    {
        attempt.stage("saving")?;
        let mut content = serde_json::from_value::<DailyRevisionContent>(current.content.clone())
            .map_err(|error| ApiError::internal(error.to_string()))?;
        if content.manual_entry_ids == manual_entry_ids {
            return Ok(current.clone());
        }
        content.manual_entry_ids = manual_entry_ids;
        let content =
            serde_json::to_value(content).map_err(|error| ApiError::internal(error.to_string()))?;
        return attempt.save(|| {
            state.store.create_generated_revision_if_current(
                &profile.id,
                local_date,
                Some(&snapshot.id),
                current_context_snapshot
                    .as_ref()
                    .map(|snapshot| snapshot.id.as_str()),
                "structured_edit",
                &content,
                Some(&current.id),
            )
        });
    }
    if current
        .as_ref()
        .is_some_and(|current| current.origin == "structured_edit")
        && !replace_edited
    {
        return Err(ApiError::conflict(
            "New evidence is available, but the current candidate has edits. Confirm replacement to regenerate.",
        ));
    }

    state
        .store
        .set_daily_generation_status(&profile.id, local_date, "running")
        .map_err(|error| ApiError::internal(error.to_string()))?;
    if let Some(context) = vault_context.as_object_mut() {
        context.insert(
            "daily_note".to_owned(),
            Value::String(window.destination_path.clone()),
        );
        if let Some(digest) = desired_context_digest.as_ref() {
            context.insert(
                "link_context_revision".to_owned(),
                Value::String(digest.clone()),
            );
        }
    }
    let args = llm::SuggestMarkdownSummaryArgs {
        vault_context,
        mode: "daily-consolidation".to_owned(),
        task: Some(
            "Create a concise, evidence-backed daily engineering record. Preserve distinct outcomes, decisions, trade-offs, validation, blockers, and follow-up."
                .to_owned(),
        ),
    };
    attempt.stage(
        if attempt.preparation_mode == llm::PreparationMode::SourceBased {
            "preparing_sources"
        } else {
            "requesting_model"
        },
    )?;
    let progress_store = state.store.clone();
    let progress_id = attempt.id.clone();
    let progress_retries = attempt.save_retries.clone();
    let progress_deadline = attempt.deadline;
    let generation_result = tokio::select! {
        biased;
        _ = attempt.cancel.changed() => Err("Generation canceled.".to_owned()),
        _ = tokio::time::sleep_until(attempt.deadline) => Err("Generation timed out.".to_owned()),
        result = llm::generate_daily_preparation_with_progress(
        attempt.model.as_ref().map(|m| &m.config),
        args.clone(),
        evidence.events,
        attempt.preparation_mode,
        move |completed, total, fallback| generation::save_with_retries(&progress_id, progress_deadline, &progress_retries, || progress_store.update_generation_attempt_progress(&progress_id, completed, total, fallback)).map(|_| ()).map_err(|error| if error.failure_code == Some("database_busy") { "database_busy".to_owned() } else { error.message }),
        ) => result,
    };
    let proposal = match generation_result {
        Ok(proposal) => proposal,
        Err(error) => {
            state
                .store
                .set_daily_generation_status(&profile.id, local_date, "failed")
                .map_err(|store_error| ApiError::internal(store_error.to_string()))?;
            let code = if error == "Generation canceled." {
                "canceled"
            } else if error == "Generation timed out." {
                "timed_out"
            } else if error == "database_busy"
                || error.contains("database is locked")
                || error.contains("database is busy")
            {
                "database_busy"
            } else {
                llm::daily_model_failure_code(&error).unwrap_or("model_failed")
            };
            let error = if error == "database_busy" {
                "Database remained busy while recording progress. Retry this draft.".to_owned()
            } else {
                error
            };
            return Err(ApiError::unprocessable(error).with_code(code));
        }
    };
    attempt.stage("saving")?;
    let draft = proposal
        .structured_draft
        .ok_or_else(|| ApiError::internal("daily generator omitted structured content"))?;
    let content = serde_json::to_value(llm::daily_revision_content(draft, manual_entry_ids, &args))
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let origin = if current.is_some() {
        "regenerated"
    } else {
        "generated"
    };
    let revision = if let Some(payload) = desired_context_payload.as_ref() {
        let context_snapshot = attempt.save(|| {
            state
                .store
                .create_context_snapshot(&profile.id, local_date, payload)
        })?;
        attempt.save(|| {
            state
                .store
                .create_generated_revision_if_current_with_provenance(
                    &profile.id,
                    local_date,
                    Some(&snapshot.id),
                    Some(&context_snapshot.id),
                    origin,
                    &content,
                    current.as_ref().map(|revision| revision.id.as_str()),
                    &attempt.model_provenance(),
                )
        })
    } else {
        attempt.save(|| {
            state
                .store
                .create_generated_revision_if_current_with_provenance(
                    &profile.id,
                    local_date,
                    Some(&snapshot.id),
                    None,
                    origin,
                    &content,
                    current.as_ref().map(|revision| revision.id.as_str()),
                    &attempt.model_provenance(),
                )
        })
    }?;
    Ok(revision)
}

async fn refocus_decide_daily_evidence(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath((date, event_id)): AxumPath<(String, String)>,
    Json(input): Json<EvidenceDecisionRequest>,
) -> Result<Json<Vec<log_inbox_core::models::SnapshotEvidence>>, ApiError> {
    authorize_refocus(&state, &headers, "review:write", true)?;
    require_cutover_for_daily_mutation(&state)?;
    let snapshot = current_snapshot_for_review(&state, &date, &input.expected_revision_id)?;
    state
        .store
        .decide_snapshot_evidence(
            &snapshot.id,
            &event_id,
            &input.disposition,
            input.related_event_id.as_deref(),
            "owner",
            input.reason.as_deref(),
        )
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    let evidence = state
        .store
        .snapshot_evidence(&snapshot.id)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    Ok(Json(evidence))
}

async fn refocus_decide_daily_evidence_batch(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(date): AxumPath<String>,
    Json(input): Json<EvidenceDecisionBatchRequest>,
) -> Result<Json<Vec<log_inbox_core::models::SnapshotEvidence>>, ApiError> {
    authorize_refocus(&state, &headers, "review:write", true)?;
    require_cutover_for_daily_mutation(&state)?;
    let snapshot = current_snapshot_for_review(&state, &date, &input.expected_revision_id)?;
    let decisions = input
        .decisions
        .into_iter()
        .map(|decision| (decision.event_id, decision.disposition))
        .collect::<Vec<_>>();
    state
        .store
        .decide_snapshot_evidence_batch(&snapshot.id, &decisions, "owner")
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    let evidence = state
        .store
        .snapshot_evidence(&snapshot.id)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    Ok(Json(evidence))
}

async fn refocus_reopen_daily_evidence(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath((date, event_id)): AxumPath<(String, String)>,
    Json(input): Json<ExpectedRevisionRequest>,
) -> Result<Json<Vec<log_inbox_core::models::SnapshotEvidence>>, ApiError> {
    authorize_refocus(&state, &headers, "review:write", true)?;
    require_cutover_for_daily_mutation(&state)?;
    let snapshot = current_snapshot_for_review(&state, &date, &input.expected_revision_id)?;
    state
        .store
        .reopen_snapshot_evidence(&snapshot.id, &event_id)
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    let evidence = state
        .store
        .snapshot_evidence(&snapshot.id)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    Ok(Json(evidence))
}

async fn refocus_defer_daily_evidence(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath((date, event_id)): AxumPath<(String, String)>,
    Json(input): Json<ExpectedRevisionRequest>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "review:write", true)?;
    require_cutover_for_daily_mutation(&state)?;
    let local_date = NaiveDate::parse_from_str(&date, "%Y-%m-%d")
        .map_err(|_| ApiError::bad_request("date must use YYYY-MM-DD"))?;
    let profile = active_refocus_workspace(&state)?;
    let deferral = state
        .store
        .defer_daily_evidence(
            &profile.id,
            local_date,
            &input.expected_revision_id,
            &event_id,
        )
        .map_err(|error| ApiError::conflict(error.to_string()))?;
    Ok(Json(json!({ "deferral": deferral })))
}

async fn refocus_reopen_deferred_daily_evidence(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath((date, event_id)): AxumPath<(String, String)>,
    Json(input): Json<ExpectedRevisionRequest>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "review:write", true)?;
    require_cutover_for_daily_mutation(&state)?;
    let local_date = NaiveDate::parse_from_str(&date, "%Y-%m-%d")
        .map_err(|_| ApiError::bad_request("date must use YYYY-MM-DD"))?;
    let profile = active_refocus_workspace(&state)?;
    let deferral = state
        .store
        .reopen_deferred_daily_evidence(
            &profile.id,
            local_date,
            &input.expected_revision_id,
            &event_id,
        )
        .map_err(|error| ApiError::conflict(error.to_string()))?;
    Ok(Json(json!({ "deferral": deferral })))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LateEvidenceBatchRequest {
    expected_revision_id: String,
    event_ids: Vec<String>,
}

/// Skip several new updates in one step; all succeed or none do.
async fn refocus_defer_daily_evidence_batch(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(date): AxumPath<String>,
    Json(input): Json<LateEvidenceBatchRequest>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "review:write", true)?;
    require_cutover_for_daily_mutation(&state)?;
    let local_date = NaiveDate::parse_from_str(&date, "%Y-%m-%d")
        .map_err(|_| ApiError::bad_request("date must use YYYY-MM-DD"))?;
    let profile = active_refocus_workspace(&state)?;
    let skipped = state
        .store
        .defer_daily_evidence_batch(
            &profile.id,
            local_date,
            &input.expected_revision_id,
            &input.event_ids,
        )
        .map_err(|error| ApiError::conflict(error.to_string()))?;
    Ok(Json(json!({ "skipped": skipped })))
}

/// Undo a batch skip.
async fn refocus_reopen_deferred_daily_evidence_batch(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(date): AxumPath<String>,
    Json(input): Json<LateEvidenceBatchRequest>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "review:write", true)?;
    require_cutover_for_daily_mutation(&state)?;
    let local_date = NaiveDate::parse_from_str(&date, "%Y-%m-%d")
        .map_err(|_| ApiError::bad_request("date must use YYYY-MM-DD"))?;
    let profile = active_refocus_workspace(&state)?;
    let reopened = state
        .store
        .reopen_deferred_daily_evidence_batch(
            &profile.id,
            local_date,
            &input.expected_revision_id,
            &input.event_ids,
        )
        .map_err(|error| ApiError::conflict(error.to_string()))?;
    Ok(Json(json!({ "reopened": reopened })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewDailyRequest {
    expected_revision_id: String,
    expected_revision_content_hash: String,
    expected_review_projection_hash: String,
}

// Read the projection token before rendering; a concurrent mutation makes the
// transactional save reject rather than approve different visible content.
fn daily_review_material(
    state: &AppState,
    workspace: &str,
    date: NaiveDate,
) -> Result<(String, ProposalRevision, String), ApiError> {
    let projection = state
        .store
        .daily_review_projection_hash(workspace, date)
        .map_err(generation::database_error)?;
    let revision = state
        .store
        .current_proposal_revision(workspace, date)
        .map_err(generation::database_error)?
        .ok_or_else(|| ApiError::conflict("save a Daily summary before reviewing"))?;
    let content = serde_json::from_value::<DailyRevisionContent>(revision.content.clone())
        .map_err(|e| ApiError::conflict(e.to_string()))?;
    let notes = state
        .store
        .manual_daily_entries(workspace, date)
        .map_err(generation::database_error)?;
    let evidence = match revision.snapshot_id.as_deref() {
        Some(id) => state
            .store
            .snapshot_evidence(id)
            .map_err(generation::database_error)?,
        None => Vec::new(),
    };
    let markdown = llm::render_daily_revision_preview(&content, &notes, &evidence);
    Ok((projection, revision, markdown))
}

async fn refocus_review_daily(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(date): AxumPath<String>,
    Json(input): Json<ReviewDailyRequest>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "review:write", true)?;
    require_cutover_for_daily_mutation(&state)?;
    let date = NaiveDate::parse_from_str(&date, "%Y-%m-%d")
        .map_err(|_| ApiError::bad_request("date must use YYYY-MM-DD"))?;
    let profile = active_refocus_workspace(&state)?;
    let (projection, revision, markdown) = daily_review_material(&state, &profile.id, date)?;
    if projection != input.expected_review_projection_hash
        || revision.id != input.expected_revision_id
        || revision.content_hash != input.expected_revision_content_hash
    {
        return Err(ApiError::conflict(
            "Daily summary changed; reload before reviewing",
        ));
    }
    state
        .store
        .mark_daily_revision_reviewed(
            &profile.id,
            date,
            &revision.id,
            &revision.content_hash,
            &projection,
            &markdown,
        )
        .map_err(|e| ApiError::conflict(e.to_string()))?;
    Ok(Json(
        json!({"reviewed_revision":state.store.reviewed_daily_revision(&profile.id,date).map_err(generation::database_error)?}),
    ))
}

async fn refocus_dismiss_daily(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(date): AxumPath<String>,
    Json(input): Json<ExpectedRevisionRequest>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "review:write", true)?;
    require_cutover_for_daily_mutation(&state)?;
    let local_date = NaiveDate::parse_from_str(&date, "%Y-%m-%d")
        .map_err(|_| ApiError::bad_request("date must use YYYY-MM-DD"))?;
    let profile = active_refocus_workspace(&state)?;
    let dismissal = state
        .store
        .dismiss_daily_revision(&profile.id, local_date, &input.expected_revision_id)
        .map_err(|error| ApiError::conflict(error.to_string()))?;
    Ok(Json(json!({ "dismissal": dismissal })))
}

async fn refocus_reopen_daily(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(date): AxumPath<String>,
    Json(input): Json<ExpectedRevisionRequest>,
) -> Result<Json<Value>, ApiError> {
    authorize_refocus(&state, &headers, "review:write", true)?;
    require_cutover_for_daily_mutation(&state)?;
    let local_date = NaiveDate::parse_from_str(&date, "%Y-%m-%d")
        .map_err(|_| ApiError::bad_request("date must use YYYY-MM-DD"))?;
    let profile = active_refocus_workspace(&state)?;
    let dismissal = state
        .store
        .reopen_daily_revision(&profile.id, local_date, &input.expected_revision_id)
        .map_err(|error| ApiError::conflict(error.to_string()))?;
    let revision = state
        .store
        .current_proposal_revision(&profile.id, local_date)
        .map_err(|error| ApiError::internal(error.to_string()))?
        .ok_or_else(|| ApiError::internal("the reopened Daily revision is missing"))?;
    let expired_evidence_count = match revision.snapshot_id.as_deref() {
        Some(snapshot_id) => state
            .store
            .snapshot_evidence(snapshot_id)
            .map_err(|error| ApiError::internal(error.to_string()))?
            .iter()
            .filter(|evidence| !evidence.available)
            .count(),
        None => 0,
    };
    Ok(Json(json!({
        "dismissal": dismissal,
        "expired_evidence_count": expired_evidence_count,
        "evidence_complete": expired_evidence_count == 0,
    })))
}

fn current_snapshot_for_review(
    state: &AppState,
    date: &str,
    expected_revision_id: &str,
) -> Result<log_inbox_core::models::EvidenceSnapshot, ApiError> {
    let local_date = NaiveDate::parse_from_str(date, "%Y-%m-%d")
        .map_err(|_| ApiError::bad_request("date must use YYYY-MM-DD"))?;
    let profile = active_refocus_workspace(state)?;
    let current = state
        .store
        .current_proposal_revision(&profile.id, local_date)
        .map_err(|error| ApiError::internal(error.to_string()))?
        .ok_or_else(|| ApiError::conflict("generate a candidate before reviewing evidence"))?;
    if current.id != expected_revision_id {
        return Err(ApiError::conflict(
            "the Daily candidate changed; reload and try again",
        ));
    }
    let snapshot_id = current
        .snapshot_id
        .ok_or_else(|| ApiError::conflict("manual-only candidates have no automated evidence"))?;
    state
        .store
        .evidence_snapshot(&snapshot_id)
        .map_err(|error| ApiError::internal(error.to_string()))?
        .ok_or_else(|| ApiError::internal("the current evidence snapshot is missing"))
}

async fn refocus_edit_daily_candidate(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(date): AxumPath<String>,
    Json(input): Json<EditDailyCandidateRequest>,
) -> Result<Json<ProposalRevision>, ApiError> {
    authorize_refocus(&state, &headers, "review:write", true)?;
    require_cutover_for_daily_mutation(&state)?;
    let local_date = NaiveDate::parse_from_str(&date, "%Y-%m-%d")
        .map_err(|_| ApiError::bad_request("date must use YYYY-MM-DD"))?;
    let profile = active_refocus_workspace(&state)?;
    let current = state
        .store
        .current_proposal_revision(&profile.id, local_date)
        .map_err(|error| ApiError::internal(error.to_string()))?
        .ok_or_else(|| ApiError::conflict("generate a candidate before editing it"))?;
    if current.id != input.expected_revision_id {
        return Err(ApiError::conflict(
            "the Daily candidate changed; reload and try again",
        ));
    }
    if current
        .content
        .get("schema_version")
        .and_then(Value::as_u64)
        != Some(input.content.schema_version)
    {
        return Err(ApiError::bad_request(
            "Editing cannot change the draft format.",
        ));
    }
    let content = serde_json::to_value(input.content)
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    let context_snapshot = state
        .store
        .proposal_context_snapshot(&current.id)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let revision = if let Some(context_snapshot) = context_snapshot.as_ref() {
        state
            .store
            .create_proposal_revision_if_current_with_context(
                &profile.id,
                local_date,
                current.snapshot_id.as_deref(),
                &context_snapshot.id,
                "structured_edit",
                &content,
                &input.expected_revision_id,
            )
    } else {
        state.store.create_proposal_revision_if_current(
            &profile.id,
            local_date,
            current.snapshot_id.as_deref(),
            "structured_edit",
            &content,
            &input.expected_revision_id,
        )
    }
    .map_err(|error| {
        if error
            .to_string()
            .contains("current proposal revision changed")
        {
            ApiError::conflict("the Daily candidate changed; reload and try again")
        } else {
            ApiError::bad_request(error.to_string())
        }
    })?;
    Ok(Json(revision))
}

fn effective_daily_window(
    local_date: NaiveDate,
    profile: &log_inbox_core::models::WorkspaceProfile,
    frozen_day: Option<&log_inbox_core::models::DailyDay>,
) -> Result<EffectiveDailyWindow, String> {
    if let Some(day) = frozen_day {
        return Ok(EffectiveDailyWindow {
            timezone: day.timezone.clone(),
            start_utc: day.start_utc,
            end_utc: day.end_utc,
            destination_path: day.destination_path.clone(),
        });
    }
    let resolved = resolve_day(local_date, &profile.timezone).map_err(|error| error.to_string())?;
    let destination_path =
        render_daily_path(&profile.daily_root, &profile.daily_pattern, local_date)
            .map_err(|error| error.to_string())?;
    Ok(EffectiveDailyWindow {
        timezone: resolved.timezone,
        start_utc: resolved.start_utc,
        end_utc: resolved.end_utc,
        destination_path,
    })
}

async fn run_daily_scheduler(state: AppState) {
    let mut last_retention_run = None;
    loop {
        let now = Utc::now();
        if last_retention_run.is_none_or(|last| now - last >= Duration::hours(1)) {
            if let Err(error) = reconcile_retention(&state, now) {
                tracing::warn!(error = %error.message, "Daily retention maintenance failed");
            }
            last_retention_run = Some(now);
        }
        if let Err(error) = reconcile_daily_schedule(&state, now).await {
            tracing::warn!(error = %error.message, "Daily schedule reconciliation failed");
        }
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
    }
}

fn reconcile_retention(state: &AppState, now: DateTime<Utc>) -> Result<(), ApiError> {
    let Some(profile) = state
        .store
        .active_workspace_profile()
        .map_err(|error| ApiError::internal(error.to_string()))?
    else {
        return Ok(());
    };
    let settings = state
        .store
        .daily_automation_settings(&profile.id)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    if settings.updated_at == DateTime::<Utc>::UNIX_EPOCH {
        return Ok(());
    }
    let report = state
        .store
        .run_retention_maintenance(&settings, now)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let migration_backups_deleted =
        migration::cleanup_expired_backups(&state.store, now, settings.recovery_retention_days)
            .map_err(|error| ApiError::internal(error.to_string()))?;
    let changed = report.raw_events_deleted
        + report.sessions_deleted
        + report.schedule_runs_deleted
        + report.reopened_dismissals_deleted
        + report.reopened_deferrals_deleted
        + report.stale_revisions_deleted
        + report.orphan_snapshots_deleted
        + report.finalized_recovery_scrubbed
        + report.imported_artifacts_deleted
        + migration_backups_deleted;
    if changed > 0 {
        tracing::info!(
            raw_events = report.raw_events_deleted,
            sessions = report.sessions_deleted,
            schedule_runs = report.schedule_runs_deleted,
            reopened_dismissals = report.reopened_dismissals_deleted,
            reopened_deferrals = report.reopened_deferrals_deleted,
            stale_revisions = report.stale_revisions_deleted,
            orphan_snapshots = report.orphan_snapshots_deleted,
            finalized_recovery = report.finalized_recovery_scrubbed,
            imported_artifacts = report.imported_artifacts_deleted,
            migration_backups = migration_backups_deleted,
            "Daily retention maintenance completed"
        );
    }
    Ok(())
}

async fn reconcile_daily_schedule(state: &AppState, now: DateTime<Utc>) -> Result<(), ApiError> {
    let Ok(guard) = state.daily_generation_lock.clone().try_lock_owned() else {
        return Ok(());
    };
    let (profile, workspace) = match active_refocus_context(state) {
        Ok(context) => context,
        Err(error) if error.status == StatusCode::CONFLICT => return Ok(()),
        Err(error) => return Err(error),
    };
    let settings = state
        .store
        .daily_automation_settings(&profile.id)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    if !settings.enabled {
        return Ok(());
    }
    let timezone = profile
        .timezone
        .parse::<chrono_tz::Tz>()
        .map_err(|_| ApiError::internal("saved workspace timezone is invalid"))?;
    let generation_time = NaiveTime::parse_from_str(&settings.generation_time, "%H:%M")
        .map_err(|_| ApiError::internal("saved generation time is invalid"))?;
    let today = now.with_timezone(&timezone).date_naive();

    for days_ago in 1..=i64::from(settings.catch_up_days) {
        let local_date = today
            .checked_sub_signed(Duration::days(days_ago))
            .ok_or_else(|| ApiError::internal("catch-up date is outside the supported range"))?;
        let due_date = local_date
            .succ_opt()
            .ok_or_else(|| ApiError::internal("scheduled date has no following day"))?;
        let due_at = resolve_local_time(due_date, generation_time, &profile.timezone)
            .map_err(|error| ApiError::internal(error.to_string()))?;
        if due_at > now {
            continue;
        }
        let resolved = resolve_day(local_date, &profile.timezone)
            .map_err(|error| ApiError::internal(error.to_string()))?;
        let has_automated_evidence = !state
            .store
            .get_events_between(resolved.start_utc, resolved.end_utc, 1)
            .map_err(|error| ApiError::internal(error.to_string()))?
            .events
            .is_empty();
        let has_manual_entries = if state
            .store
            .daily_day(&profile.id, local_date)
            .map_err(|error| ApiError::internal(error.to_string()))?
            .is_some()
        {
            !state
                .store
                .manual_daily_entries(&profile.id, local_date)
                .map_err(|error| ApiError::internal(error.to_string()))?
                .is_empty()
        } else {
            false
        };
        if !has_automated_evidence && !has_manual_entries {
            continue;
        }

        let destination =
            render_daily_path(&profile.daily_root, &profile.daily_pattern, local_date)
                .map_err(|error| ApiError::internal(error.to_string()))?;
        ensure_refocus_daily_day(state, &profile, &workspace, local_date, &destination)?;
        state
            .store
            .enqueue_daily_schedule_run(
                &profile.id,
                local_date,
                due_at,
                &profile.timezone,
                &settings.updated_at.to_rfc3339(),
            )
            .map_err(|error| ApiError::internal(error.to_string()))?;
        let Some(claim) = state
            .store
            .claim_daily_schedule_run(&profile.id, local_date, now)
            .map_err(|error| ApiError::internal(error.to_string()))?
        else {
            continue;
        };
        let claim_token = claim
            .claim_token
            .as_deref()
            .ok_or_else(|| ApiError::internal("claimed schedule run has no claim token"))?;
        if state
            .store
            .current_proposal_revision(&profile.id, local_date)
            .map_err(|error| ApiError::internal(error.to_string()))?
            .is_some()
        {
            state
                .store
                .finish_daily_schedule_run(&profile.id, local_date, claim_token, None, Utc::now())
                .map_err(|error| ApiError::internal(error.to_string()))?;
            return Ok(());
        }
        state
            .store
            .set_daily_generation_status(&profile.id, local_date, "queued")
            .map_err(|error| ApiError::internal(error.to_string()))?;
        let (attempt, _) = generation::begin(state, local_date, "scheduled")?;
        match generation::run(state, local_date, false, None, attempt, guard).await {
            Ok(_) => {
                state
                    .store
                    .finish_daily_schedule_run(
                        &profile.id,
                        local_date,
                        claim_token,
                        None,
                        Utc::now(),
                    )
                    .map_err(|error| ApiError::internal(error.to_string()))?;
            }
            Err(error) if error.message == "Generation canceled." => {}
            Err(error)
                if error.status == StatusCode::CONFLICT
                    && error.message.contains("current candidate has edits") =>
            {
                state
                    .store
                    .finish_daily_schedule_run(
                        &profile.id,
                        local_date,
                        claim_token,
                        None,
                        Utc::now(),
                    )
                    .map_err(|error| ApiError::internal(error.to_string()))?;
            }
            Err(error) => {
                state
                    .store
                    .finish_daily_schedule_run(
                        &profile.id,
                        local_date,
                        claim_token,
                        Some(&bounded_schedule_error(&error.message)),
                        Utc::now(),
                    )
                    .map_err(|store_error| ApiError::internal(store_error.to_string()))?;
            }
        }
        // Process at most one claimed day per reconciliation. This keeps the UI and
        // model workload aligned around one terminal result before another day starts.
        return Ok(());
    }
    Ok(())
}

fn bounded_schedule_error(message: &str) -> String {
    if llm::daily_model_failure_code(message).is_some() {
        return message.to_owned();
    }
    if message.contains("LLM daily draft did not match the structured schema") {
        return "The selected model returned an invalid Daily draft. Nothing was written; retry generation. If it repeats, check the configured model or disable automatic preparation until the model is corrected.".to_owned();
    }
    let sanitized = message
        .chars()
        .map(|character| {
            if character.is_control() && !matches!(character, '\n' | '\t') {
                ' '
            } else {
                character
            }
        })
        .take(512)
        .collect::<String>();
    if sanitized.trim().is_empty() {
        "Daily generation failed".to_owned()
    } else {
        sanitized
    }
}

fn authorize_refocus(
    state: &AppState,
    headers: &HeaderMap,
    scope: &str,
    require_csrf: bool,
) -> Result<log_inbox_core::models::DashboardSession, ApiError> {
    validate_request_boundary(&state.refocus, headers, require_csrf)?;
    let token = session_cookie(headers)
        .ok_or_else(|| ApiError::unauthorized("dashboard session cookie is missing"))?;
    let csrf = require_csrf
        .then(|| {
            headers
                .get("x-csrf-token")
                .and_then(|value| value.to_str().ok())
        })
        .flatten();
    if require_csrf && csrf.is_none() {
        return Err(ApiError::forbidden("CSRF token is required"));
    }
    state
        .store
        // The absolute expiry and cookie lifetime still enforce the selected session policy;
        // this refresh window must cover remembered sessions after an idle period.
        .authenticate_dashboard_session(token, csrf, scope, Utc::now(), Duration::days(30))
        .map_err(|_| ApiError::unauthorized("dashboard session is not authorized"))
}

fn validate_request_boundary(
    config: &RefocusConfig,
    headers: &HeaderMap,
    require_origin: bool,
) -> Result<(), ApiError> {
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| ApiError::forbidden("Host header is required"))?;
    if !config.allowed_hosts.contains(host) {
        return Err(ApiError::forbidden("request Host is not allowed"));
    }
    if require_origin {
        let origin = headers
            .get(header::ORIGIN)
            .and_then(|value| value.to_str().ok())
            .ok_or_else(|| ApiError::forbidden("Origin header is required"))?;
        if !config.allowed_origins.contains(origin) {
            return Err(ApiError::forbidden("request Origin is not allowed"));
        }
    }
    Ok(())
}

fn session_cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .map(str::trim)
        .find_map(|cookie| cookie.strip_prefix("log_inbox_session="))
}

fn request_uses_https(headers: &HeaderMap) -> bool {
    headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|origin| origin.starts_with("https://"))
}

async fn time_report_page() -> Response {
    (
        [(header::CACHE_CONTROL, "no-cache")],
        Html(include_str!("../assets/time-report.html")),
    )
        .into_response()
}

async fn glossary_page() -> Response {
    (
        [(header::CACHE_CONTROL, "no-cache")],
        Html(glossary::page(include_str!("../assets/glossary.html"))),
    )
        .into_response()
}

/// Old `/?view=settings&section=...` and `/?view=dashboard` links now live on
/// the Settings page. Reference notes keep their `/?view=knowledge` address.
fn settings_redirect(query: &std::collections::HashMap<String, String>) -> Option<String> {
    let view = query.get("view").map(String::as_str)?;
    let section = match view {
        "dashboard" => "overview",
        "settings" => match query.get("section").map(String::as_str) {
            Some("destination") => "sync",
            Some("generation" | "preparation") => "draft",
            Some(other @ ("agents" | "draft" | "sync" | "overview" | "account")) => other,
            _ => "agents",
        },
        _ => return None,
    };
    Some(format!("/settings?section={section}"))
}

async fn dashboard_page(
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Response {
    if let Some(target) = settings_redirect(&query) {
        return Redirect::temporary(&target).into_response();
    }
    (
        [(header::CACHE_CONTROL, "no-cache")],
        Html(include_str!("../assets/daily.html")),
    )
        .into_response()
}

async fn dashboard_asset(AxumPath(name): AxumPath<String>) -> Response {
    let (content_type, body) = match name.as_str() {
        "daily.js" => ("text/javascript", include_str!("../assets/daily.js")),
        "daily-recap.js" => ("text/javascript", include_str!("../assets/daily-recap.js")),
        "quick-add.js" => ("text/javascript", include_str!("../assets/quick-add.js")),
        "time-report.js" => ("text/javascript", include_str!("../assets/time-report.js")),
        "time-report.css" => ("text/css", include_str!("../assets/time-report.css")),
        "glossary.css" => ("text/css", include_str!("../assets/glossary.css")),
        "space.html" => (
            "text/html; charset=utf-8",
            include_str!("../assets/space.html"),
        ),
        "space.js" => ("text/javascript", include_str!("../assets/space.js")),
        "space.css" => ("text/css", include_str!("../assets/space.css")),
        "daily-rail.js" => ("text/javascript", include_str!("../assets/daily-rail.js")),
        "daily-helpers.js" => (
            "text/javascript",
            include_str!("../assets/daily-helpers.js"),
        ),
        "daily-kb.js" => ("text/javascript", include_str!("../assets/daily-kb.js")),
        "daily-references.js" => (
            "text/javascript",
            include_str!("../assets/daily-references.js"),
        ),
        "daily-dashboard.js" => (
            "text/javascript",
            include_str!("../assets/daily-dashboard.js"),
        ),
        "daily-generation.js" => (
            "text/javascript",
            include_str!("../assets/daily-generation.js"),
        ),
        "daily-settings.js" => (
            "text/javascript",
            include_str!("../assets/daily-settings.js"),
        ),
        "daily-navigation.js" => (
            "text/javascript",
            include_str!("../assets/daily-navigation.js"),
        ),
        "daily-history.js" => (
            "text/javascript; charset=utf-8",
            include_str!("../assets/daily-history.js"),
        ),
        "daily.css" => ("text/css", include_str!("../assets/daily.css")),
        "glossary.js" => ("text/javascript", include_str!("../assets/glossary.js")),
        "shell.js" => ("text/javascript", include_str!("../assets/shell.js")),
        "shell.css" => ("text/css", include_str!("../assets/shell.css")),
        "claude-code-log-inbox.py" => (
            "text/x-python; charset=utf-8",
            include_str!("../assets/claude-code-log-inbox.py"),
        ),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        body,
    )
        .into_response()
}

async fn favicon() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "image/x-icon"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        include_bytes!("../assets/favicon.ico").as_slice(),
    )
}

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    message: String,
    failure_code: Option<&'static str>,
}

impl ApiError {
    fn with_code(mut self, code: &'static str) -> Self {
        self.failure_code = Some(code);
        self
    }

    fn invalid_references(message: impl Into<String>) -> Self {
        Self::unprocessable(message).with_code("reference_context_invalid")
    }
    fn unauthorized(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            failure_code: None,
            message: message.into(),
        }
    }

    fn forbidden(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            failure_code: None,
            message: message.into(),
        }
    }

    fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            failure_code: None,
            message: message.into(),
        }
    }

    fn internal(message: impl Into<String>) -> Self {
        let message = message.into();
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            failure_code: if message.contains("database is locked")
                || message.contains("database is busy")
            {
                Some("database_busy")
            } else {
                None
            },
            message,
        }
    }

    fn conflict(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            failure_code: None,
            message: message.into(),
        }
    }

    fn unprocessable(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            failure_code: None,
            message: message.into(),
        }
    }

    fn not_found(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            failure_code: None,
            message: message.into(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        if let Some(code) = self.failure_code {
            return (self.status, Json(json!({"error":self.message,"code":code}))).into_response();
        }
        if let Some(message) = self.message.strip_prefix("generation_busy: ") {
            return (
                self.status,
                Json(json!({"error": message, "code": "generation_busy"})),
            )
                .into_response();
        }
        (self.status, Json(json!({ "error": self.message }))).into_response()
    }
}

#[cfg(test)]
mod knowledge_destination_tests {
    #[test]
    fn knowledge_review_errors_are_reduced_to_safe_recovery_codes() {
        assert_eq!(
            super::public_knowledge_resolution_error_code(
                "Mapped reference note Products/Alpha.md is not available in the selected reference collections."
            ),
            "mapping_outside_collections"
        );
        assert_eq!(
            super::public_knowledge_resolution_error_code(
                "Knowledge catalog exceeds 2000 unique notes"
            ),
            "catalog_limit"
        );
        assert_eq!(
            super::public_knowledge_resolution_error_code("unexpected resolver failure"),
            "resolver_error"
        );
    }

    #[test]
    fn old_settings_and_dashboard_links_redirect_to_the_settings_page() {
        let q = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect::<std::collections::HashMap<_, _>>()
        };
        assert_eq!(
            super::settings_redirect(&q(&[("view", "settings")])).as_deref(),
            Some("/settings?section=agents")
        );
        assert_eq!(
            super::settings_redirect(&q(&[("view", "settings"), ("section", "destination")]))
                .as_deref(),
            Some("/settings?section=sync")
        );
        assert_eq!(
            super::settings_redirect(&q(&[("view", "settings"), ("section", "generation")]))
                .as_deref(),
            Some("/settings?section=draft")
        );
        assert_eq!(
            super::settings_redirect(&q(&[("view", "dashboard")])).as_deref(),
            Some("/settings?section=overview")
        );
        assert_eq!(super::settings_redirect(&q(&[("view", "knowledge")])), None);
        assert_eq!(
            super::settings_redirect(&q(&[("date", "2026-09-08")])),
            None
        );
    }

    #[tokio::test]
    async fn dashboard_assets_are_embedded_and_explicitly_allowlisted() {
        for (name, content_type) in [
            ("daily.js", "text/javascript"),
            ("daily-navigation.js", "text/javascript"),
            ("daily-helpers.js", "text/javascript"),
            ("daily-rail.js", "text/javascript"),
            ("daily-recap.js", "text/javascript"),
            ("quick-add.js", "text/javascript"),
            ("time-report.js", "text/javascript"),
            ("time-report.css", "text/css"),
            ("glossary.css", "text/css"),
            ("space.html", "text/html; charset=utf-8"),
            ("space.js", "text/javascript"),
            ("space.css", "text/css"),
            ("daily-references.js", "text/javascript"),
            ("daily-settings.js", "text/javascript"),
            ("daily.css", "text/css"),
            ("glossary.js", "text/javascript"),
            ("shell.js", "text/javascript"),
            ("shell.css", "text/css"),
            ("claude-code-log-inbox.py", "text/x-python; charset=utf-8"),
        ] {
            let response = super::dashboard_asset(axum::extract::Path(name.to_owned())).await;
            assert_eq!(response.status(), axum::http::StatusCode::OK);
            assert_eq!(
                response.headers()[axum::http::header::CONTENT_TYPE],
                content_type
            );
            assert_eq!(
                response.headers()[axum::http::header::CACHE_CONTROL],
                "no-cache"
            );
            assert!(
                !axum::body::to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
        let response =
            super::dashboard_asset(axum::extract::Path("../Cargo.toml".to_owned())).await;
        assert_eq!(response.status(), axum::http::StatusCode::NOT_FOUND);
    }
    use super::*;
    use tower::ServiceExt;

    #[test]
    fn only_live_ids_absent_from_the_snapshot_are_new_evidence() {
        let snapshot = vec!["expired".to_owned(), "still-live".to_owned()];
        assert!(!has_new_automated_evidence(&["still-live"], &snapshot));
        assert!(has_new_automated_evidence(
            &["still-live", "arrived-late"],
            &snapshot
        ));
    }

    #[test]
    fn overview_marks_only_unhandled_automated_past_days_as_missed() {
        let today = NaiveDate::from_ymd_opt(2026, 9, 10).unwrap();
        let yesterday = NaiveDate::from_ymd_opt(2026, 9, 9).unwrap();
        assert_eq!(
            daily_overview_status(yesterday, today, None, None, None, None, true, false, false),
            "missed"
        );
        assert_eq!(
            daily_overview_status(yesterday, today, None, None, None, None, false, true, false),
            "notes_unreviewed"
        );
        assert_eq!(
            daily_overview_status(today, today, None, None, None, None, false, false, false),
            "not_started"
        );
    }

    #[test]
    fn daily_context_projection_never_exposes_catalog_or_mapping_metadata() {
        let snapshot = log_inbox_core::models::ContextSnapshot {
            id: "context_1".to_owned(),
            workspace_id: "workspace_1".to_owned(),
            local_date: NaiveDate::from_ymd_opt(2026, 9, 9).unwrap(),
            snapshot_digest: "a".repeat(64),
            payload: json!({
                "schema_version": 1,
                "resolver_version": "exact-v1",
                "root_binding": "private-root-binding",
                "catalog_note_count": 42,
                "used_notes": [{"path": "Private/Alpha.md", "title": "Alpha"}],
                "resolved_groups": [{"canonical_note_path": "Private/Alpha.md"}],
                "mappings": [{"selectors": [{"field": "repo", "value": "secret"}]}],
                "workstream_links": {},
                "diagnostics": {"missing_roots": ["Private/Missing"]}
            }),
            created_at: Utc::now(),
        };
        let projected = public_context_snapshot(&snapshot);
        let text = projected.to_string();
        assert_eq!(projected["used_note_count"], 1);
        assert_eq!(projected["resolved_group_count"], 1);
        assert_eq!(projected["diagnostics"]["missing_root_count"], 1);
        for private in [
            "Private/Alpha.md",
            "Private/Missing",
            "private-root-binding",
            "secret",
        ] {
            assert!(!text.contains(private));
        }
    }

    #[test]
    fn open_context_comparison_projection_keeps_randomized_assignment_blind() {
        let state = test_state();
        let content = DailyRevisionContent {
            recap: None,
            schema_version: 1,
            workstreams: Vec::new(),
            manual_entry_ids: Vec::new(),
            open_questions: Vec::new(),
        };
        let comparison = ContextComparison {
            id: "comparison_1".to_owned(),
            schema_version: 1,
            workspace_id: "workspace_1".to_owned(),
            local_date: NaiveDate::from_ymd_opt(2026, 9, 9).unwrap(),
            source_revision_id: "revision_1".to_owned(),
            snapshot_id: "snapshot_1".to_owned(),
            context_snapshot_id: "context_1".to_owned(),
            arm_a_content: content.clone(),
            arm_b_content: content,
            arm_a_kind: None,
            model_fingerprint: "a".repeat(64),
            contract_fingerprint: "b".repeat(64),
            state: "open".to_owned(),
            decision: None,
            created_at: Utc::now(),
        };
        let projection = public_context_comparison(&state, &comparison).expect("projection builds");
        assert!(projection.get("assignment").is_none());
        assert!(!projection.to_string().contains("with_context"));
        assert!(!projection.to_string().contains("without_context"));
    }

    pub(super) fn test_state_for_replay() -> AppState {
        test_state()
    }

    fn test_state() -> AppState {
        let store = Store::open(
            std::env::temp_dir().join(format!("log-inbox-router-{}.sqlite3", uuid::Uuid::new_v4())),
        )
        .expect("test store opens");
        let workspace_root = std::env::temp_dir().join(format!(
            "log-inbox-router-workspace-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&workspace_root).expect("test workspace creates");
        AppState {
            store,
            llm_config: None,
            legacy_proposal_dir: None,
            legacy_support_files: Vec::new(),
            apply_lock: Arc::new(Mutex::new(())),
            knowledge_write_lock: Arc::new(Mutex::new(())),
            daily_generation_lock: Arc::new(tokio::sync::Mutex::new(())),
            generation_cancel: Arc::new(Mutex::new(None)),
            refocus: RefocusConfig {
                allowed_hosts: HashSet::from(["localhost:8788".to_owned()]),
                allowed_origins: HashSet::from(["http://localhost:8788".to_owned()]),
            },
            workspace: InspectedWorkspace::inspect(&workspace_root).expect("workspace inspects"),
        }
    }

    pub(super) fn generation_model_response(body: &Value) -> Value {
        if let Some(content) = llm::test_recap_response(body) {
            return json!({"choices":[{"message":{"content":content.to_string()}}]});
        }
        let prompt = body["messages"][1]["content"].as_str().unwrap();
        let properties = body["response_format"]["json_schema"]["schema"]["properties"]
            .as_object()
            .unwrap();
        let content = if prompt.starts_with("Stage: topic partition") {
            let count = properties["assignments"]["minItems"].as_u64().unwrap() as usize;
            assert_eq!(properties["assignments"]["maxItems"], count);
            json!({"assignments":vec![0; count]})
        } else {
            assert!(prompt.starts_with("Stage: fact composition"));
            let groups: Value = serde_json::from_str(
                prompt
                    .split_once("\n\nExtracted evidence groups:\n")
                    .unwrap()
                    .1
                    .split_once("\n\nReturn JSON")
                    .unwrap()
                    .0,
            )
            .unwrap();
            const FIELDS: [&str; 6] = [
                "outcome",
                "decision",
                "trade_off",
                "validation",
                "blocker",
                "follow_up",
            ];
            let fact_topics = groups[0]["facts"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| (row[0].as_u64().unwrap(), row[1].to_string()))
                .collect::<std::collections::BTreeMap<_, _>>();
            let decoded_choices = groups[0]["bundle_choices"].as_array().unwrap().iter().map(|row| {
                let topics = row[2].as_array().unwrap().iter().map(|fact| fact_topics[&fact.as_u64().unwrap()].clone())
                    .collect::<HashSet<_>>();
                let facts = row[2].as_array().unwrap().iter().map(Value::to_string).collect::<Vec<_>>();
                json!({"id":row[0], "field":FIELDS[row[1].as_u64().unwrap() as usize], "fact_ids":facts, "topic_ids":topics})
            }).collect::<Vec<_>>();
            let choices = decoded_choices.iter().collect::<Vec<_>>();
            Value::Object(
                properties
                    .iter()
                    .map(|(field, schema)| {
                        if schema["maxItems"] == 0 {
                            return (field.clone(), json!([]));
                        }
                        let authorized = schema["items"]["enum"].as_array().unwrap();
                        let candidates = choices
                            .iter()
                            .copied()
                            .filter(|choice| {
                                choice["field"] == field.as_str()
                                    && authorized.contains(&choice["id"])
                            })
                            .collect::<Vec<_>>();
                        let mut needed = groups[0]["mandatory_topic_fields"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .filter(|requirement| {
                                FIELDS[requirement[0].as_u64().unwrap() as usize] == field.as_str()
                            })
                            .flat_map(|requirement| requirement[1].as_array().unwrap())
                            .map(Value::to_string)
                            .collect::<HashSet<_>>();
                        if needed.is_empty() {
                            needed = candidates
                                .iter()
                                .flat_map(|choice| choice["topic_ids"].as_array().unwrap())
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect();
                        }
                        let mut used = HashSet::new();
                        let mut selected = Vec::new();
                        while !needed.is_empty() && selected.len() < 4 {
                            let choice = candidates
                                .iter()
                                .copied()
                                .filter(|choice| {
                                    choice["fact_ids"]
                                        .as_array()
                                        .unwrap()
                                        .iter()
                                        .all(|id| !used.contains(id.as_str().unwrap()))
                                })
                                .max_by_key(|choice| {
                                    (
                                        choice["topic_ids"]
                                            .as_array()
                                            .unwrap()
                                            .iter()
                                            .filter(|id| needed.contains(id.as_str().unwrap()))
                                            .count(),
                                        choice["fact_ids"].as_array().unwrap().len(),
                                    )
                                })
                                .unwrap();
                            for id in choice["topic_ids"].as_array().unwrap() {
                                needed.remove(id.as_str().unwrap());
                            }
                            for id in choice["fact_ids"].as_array().unwrap() {
                                used.insert(id.as_str().unwrap());
                            }
                            selected.push(choice["id"].clone());
                        }
                        assert!(
                            needed.is_empty(),
                            "fixture must cover every offered topic within four facts"
                        );
                        (field.clone(), Value::Array(selected))
                    })
                    .collect(),
            )
        };
        json!({"choices":[{"message":{"content":content.to_string()}}]})
    }

    fn generation_test_state() -> (AppState, WorkspaceProfile, NaiveDate) {
        let state = test_state();
        let profile = state
            .store
            .save_active_workspace_profile(
                state.workspace.root_binding(),
                "UTC",
                "Work Log",
                "{date}.md",
                None,
                "markdown",
                None,
            )
            .unwrap();
        let date = NaiveDate::from_ymd_opt(2026, 9, 9).unwrap();
        state
            .store
            .ensure_daily_day(date, "Work Log/2026-09-09.md", None)
            .unwrap();
        state
            .store
            .insert_event(log_inbox_core::models::LogEventInput {
                timestamp: Some("2026-09-09T10:00:00Z".parse().unwrap()),
                source: "codex/test".to_owned(),
                level: None,
                message: "Validated the generation lifecycle.".to_owned(),
                metadata: Some(serde_json::from_value(json!({"repo":"alpha"})).unwrap()),
                fingerprint: None,
            })
            .unwrap();
        (state, profile, date)
    }

    #[test]
    fn recap_api_coverage_is_unknown_for_omitted_edited_or_missing_evidence() {
        let (state, profile, date) = generation_test_state();
        let events = state
            .store
            .get_events_between(
                "2026-09-09T00:00:00Z".parse().unwrap(),
                "2026-09-10T00:00:00Z".parse().unwrap(),
                10,
            )
            .unwrap()
            .events;
        let id = events[0].id.clone();
        let snapshot = state
            .store
            .create_evidence_snapshot(&profile.id, date, std::slice::from_ref(&id))
            .unwrap();
        let fact = json!({"text":"Validated the generation lifecycle.","evidence_event_ids":[id]});
        let revision = log_inbox_core::models::ProposalRevision {
            id: "synthetic".into(),
            workspace_id: profile.id.clone(),
            local_date: date,
            snapshot_id: Some(snapshot.id.clone()),
            revision_number: 1,
            origin: "generated".into(),
            content: json!({"schema_version":1,"workstreams":[{"id":"one","title":"Synthetic","evidence_event_ids":[id],"outcome":[fact]}],"recap":{"summary":fact,"topics":[{"title":"Synthetic","done":fact,"pending":null}]}}),
            content_hash: "synthetic".into(),
            created_at: Utc::now(),
        };
        let coverage = |revision| {
            let evidence = state.store.snapshot_evidence(&snapshot.id).unwrap();
            let mut effective = events.clone();
            state
                .store
                .apply_event_metadata_overrides(&profile.id, &mut effective)
                .unwrap();
            revision_recap_coverage(revision, &evidence, &events, &effective)
        };
        assert_eq!(coverage(Some(&revision))["status"], "complete");
        let frozen = state.store.snapshot_evidence(&snapshot.id).unwrap();
        assert_eq!(
            revision_recap_coverage(Some(&revision), &frozen, &[], &events)["status"],
            "unknown"
        );
        assert_eq!(
            revision_recap_coverage(Some(&revision), &frozen, &events, &[])["status"],
            "unknown"
        );
        // Recompute from the actual edited revision citations, not retained IDs.
        let mut two_events = events.clone();
        let mut second = events[0].clone();
        second.id = "second-report".into();
        second.message = "Implemented separate synthetic behavior.".into();
        second.metadata.insert(
            "outcome".into(),
            json!("Implemented separate synthetic behavior."),
        );
        second.metadata.insert("task_id".into(), json!("second"));
        let mut second_frozen = frozen[0].clone();
        second_frozen.event_id = second.id.clone();
        second_frozen.position = 1;
        second_frozen.event_digest = log_inbox_core::evidence_event_digest(&second).unwrap();
        two_events.push(second);
        let mut two_frozen = vec![second_frozen, frozen[0].clone()];
        let mut edited_revision = revision.clone();
        edited_revision.content["workstreams"].as_array_mut().unwrap().push(json!({
            "id":"second","title":"Separate behavior","evidence_event_ids":["second-report"],
            "outcome":[{"text":"Implemented separate synthetic behavior.","evidence_event_ids":["second-report"]}]
        }));
        assert_eq!(
            revision_recap_coverage(
                Some(&edited_revision),
                &two_frozen,
                &two_events,
                &two_events
            )["status"],
            "partial"
        );
        edited_revision.content["recap"]["summary"]["evidence_event_ids"]
            .as_array_mut()
            .unwrap()
            .push(json!("second-report"));
        assert_eq!(
            revision_recap_coverage(
                Some(&edited_revision),
                &two_frozen,
                &two_events,
                &two_events
            )["status"],
            "complete"
        );
        two_frozen.reverse();
        two_events.reverse();
        assert_eq!(
            revision_recap_coverage(
                Some(&edited_revision),
                &two_frozen,
                &two_events,
                &two_events
            )["status"],
            "complete"
        );
        let mut expired = frozen.clone();
        expired[0].available = false;
        assert_eq!(
            revision_recap_coverage(Some(&revision), &expired, &events, &events)["status"],
            "unknown"
        );
        let mut changed = events.clone();
        changed[0].message = "Changed source report.".into();
        assert_eq!(
            revision_recap_coverage(Some(&revision), &frozen, &changed, &changed)["status"],
            "unknown"
        );
        state
            .store
            .decide_snapshot_evidence(&snapshot.id, &id, "omit", None, "owner", None)
            .unwrap();
        assert_eq!(coverage(Some(&revision)), json!({"status":"unknown"}));
        state
            .store
            .reopen_snapshot_evidence(&snapshot.id, &id)
            .unwrap();
        state
            .store
            .save_event_metadata_override(&profile.id, &id, "repo", json!("edited"))
            .unwrap();
        assert_eq!(coverage(Some(&revision))["status"], "unknown");
        let mut missing_snapshot = revision.clone();
        missing_snapshot.snapshot_id = None;
        assert_eq!(coverage(Some(&missing_snapshot))["status"], "unknown");
        assert_eq!(coverage(None)["status"], "unknown");
    }

    #[test]
    fn reviewed_recap_coverage_distinguishes_absent_unknown_and_matching_review() {
        let revision = log_inbox_core::models::ProposalRevision {
            id: "reviewed".into(),
            workspace_id: "synthetic".into(),
            local_date: NaiveDate::from_ymd_opt(2026, 9, 9).unwrap(),
            snapshot_id: None,
            revision_number: 1,
            origin: "generated".into(),
            content: json!({"recap":{}}),
            content_hash: "synthetic".into(),
            created_at: Utc::now(),
        };
        let review = json!({"revision_id":"reviewed","projection_hash":"projection"});
        let exact = json!({"status":"partial","missed_report_ids":["two"]});
        let evaluate = |content, current, hash| {
            reviewed_recap_coverage_value(Some(&review), content, current, hash, &exact)
        };
        assert_eq!(evaluate(None, Some(&revision), "projection"), Value::Null);
        let mut no_recap = revision.clone();
        no_recap.content = json!({});
        assert_eq!(
            evaluate(Some(&no_recap), Some(&revision), "projection"),
            Value::Null
        );
        let mut null_recap = revision.clone();
        null_recap.content = json!({"recap":null});
        assert_eq!(
            evaluate(Some(&null_recap), Some(&revision), "projection"),
            Value::Null
        );
        assert_eq!(
            evaluate(Some(&revision), Some(&revision), "projection"),
            exact
        );
        assert_eq!(
            evaluate(Some(&revision), Some(&revision), "changed"),
            json!({"status":"unknown"})
        );
        let mut newer = revision.clone();
        newer.id = "newer".into();
        assert_eq!(
            evaluate(Some(&revision), Some(&newer), "projection"),
            json!({"status":"unknown"})
        );
        assert_eq!(
            evaluate(Some(&revision), None, "projection"),
            json!({"status":"unknown"})
        );
    }

    #[tokio::test]
    async fn month_summary_and_latest_report_serve_the_rail_and_footer() {
        let (state, _profile, _date) = generation_test_state();
        let credentials = generate_session_credentials();
        state
            .store
            .create_dashboard_session(
                &credentials,
                &["logs:read".into()],
                Utc::now(),
                Duration::hours(1),
                Duration::hours(1),
            )
            .unwrap();
        let cookie = format!("log_inbox_session={}", credentials.session_token);
        let app = build_router(state);
        for uri in ["/api/v2/daily-months/2026-09", "/api/v2/activity/latest"] {
            assert_eq!(
                json_response(app.clone(), "GET", uri, json!({}), None, None)
                    .await
                    .status(),
                StatusCode::UNAUTHORIZED
            );
        }
        let month = response_json(
            json_response(
                app.clone(),
                "GET",
                "/api/v2/daily-months/2026-09",
                json!({}),
                Some(&cookie),
                None,
            )
            .await,
        )
        .await;
        let days = month["days"].as_array().unwrap();
        assert_eq!(days.len(), 30);
        let busy = days
            .iter()
            .find(|day| day["local_date"] == "2026-09-09")
            .unwrap();
        assert_eq!(busy["event_count"], 1);
        let quiet = days
            .iter()
            .find(|day| day["local_date"] == "2026-09-10")
            .unwrap();
        assert_eq!(quiet["event_count"], 0);
        assert_eq!(
            json_response(
                app.clone(),
                "GET",
                "/api/v2/daily-months/2026-13",
                json!({}),
                Some(&cookie),
                None
            )
            .await
            .status(),
            StatusCode::BAD_REQUEST
        );
        // The fixture event was received just now, so the footer has a time.
        let latest = response_json(
            json_response(
                app,
                "GET",
                "/api/v2/activity/latest",
                json!({}),
                Some(&cookie),
                None,
            )
            .await,
        )
        .await;
        assert!(latest["latest_received_at"].is_string());
        assert!(latest["server_now"].is_string());
    }

    #[tokio::test]
    async fn history_and_dashboard_preferences_require_auth_and_scope_mutations() {
        let (state, profile, date) = generation_test_state();
        let credentials = generate_session_credentials();
        state
            .store
            .create_dashboard_session(
                &credentials,
                &["logs:read".into(), "settings:write".into()],
                Utc::now(),
                Duration::hours(1),
                Duration::hours(1),
            )
            .unwrap();
        let cookie = format!("log_inbox_session={}", credentials.session_token);
        let app = build_router(state.clone());
        let search = "/api/v2/history/search?q=Validated";
        assert_eq!(
            json_response(app.clone(), "GET", search, json!({}), None, None)
                .await
                .status(),
            StatusCode::UNAUTHORIZED
        );
        let result =
            json_response(app.clone(), "GET", search, json!({}), Some(&cookie), None).await;
        assert_eq!(result.status(), StatusCode::OK);
        let result = response_json(result).await;
        assert_eq!(result["matches"][0]["local_date"], date.to_string());
        assert_eq!(result["matches"][0]["kind"], "activity");
        let id = result["matches"][0]["id"].as_str().unwrap();
        let target = format!("/api/v2/daily/{date}/activity/{id}");
        assert_eq!(
            json_response(app.clone(), "GET", &target, json!({}), Some(&cookie), None)
                .await
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            json_response(
                app.clone(),
                "GET",
                "/api/v2/history/search?q=",
                json!({}),
                Some(&cookie),
                None
            )
            .await
            .status(),
            StatusCode::BAD_REQUEST
        );
        let uri = "/api/v2/settings/dashboard";
        let defaults = response_json(
            json_response(app.clone(), "GET", uri, json!({}), Some(&cookie), None).await,
        )
        .await;
        assert_eq!(defaults["recent_days"], 10);
        assert_eq!(
            json_response(
                app.clone(),
                "PUT",
                uri,
                json!({"recent_days":30}),
                Some(&cookie),
                None
            )
            .await
            .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            json_response(
                app.clone(),
                "PUT",
                uri,
                json!({"recent_days":9}),
                Some(&cookie),
                Some(&credentials.csrf_token)
            )
            .await
            .status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            json_response(
                app.clone(),
                "PUT",
                uri,
                json!({"recent_days":30}),
                Some(&cookie),
                Some(&credentials.csrf_token)
            )
            .await
            .status(),
            StatusCode::OK
        );
        assert_eq!(state.store.recent_days_preference(&profile.id).unwrap(), 30);
        let overview = response_json(
            json_response(
                app.clone(),
                "GET",
                "/api/v2/daily/overview",
                json!({}),
                Some(&cookie),
                None,
            )
            .await,
        )
        .await;
        assert_eq!(overview["recent_days"], 30);
        let overview = response_json(
            json_response(
                app.clone(),
                "GET",
                "/api/v2/daily/overview?limit=7",
                json!({}),
                Some(&cookie),
                None,
            )
            .await,
        )
        .await;
        assert_eq!(overview["recent_days"], 7);
        let readonly = generate_session_credentials();
        state
            .store
            .create_dashboard_session(
                &readonly,
                &["logs:read".into()],
                Utc::now(),
                Duration::hours(1),
                Duration::hours(1),
            )
            .unwrap();
        let readonly_cookie = format!("log_inbox_session={}", readonly.session_token);
        assert_eq!(
            json_response(
                app.clone(),
                "GET",
                search,
                json!({}),
                Some(&readonly_cookie),
                None
            )
            .await
            .status(),
            StatusCode::OK
        );
        assert_eq!(
            json_response(
                app,
                "PUT",
                uri,
                json!({"recent_days":7}),
                Some(&readonly_cookie),
                Some(&readonly.csrf_token)
            )
            .await
            .status(),
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    async fn activity_record_works_without_model_and_uses_reviewed_apply() {
        let (state, profile, date) = generation_test_state();
        let manual = state
            .store
            .create_manual_daily_entry(&profile.id, date, "My own words.", &[])
            .unwrap();
        let credentials = generate_session_credentials();
        state
            .store
            .create_dashboard_session(
                &credentials,
                &[
                    "draft:generate".into(),
                    "logs:read".into(),
                    "review:write".into(),
                    "vault:write".into(),
                ],
                Utc::now(),
                Duration::hours(1),
                Duration::hours(1),
            )
            .unwrap();
        let cookie = format!("log_inbox_session={}", credentials.session_token);
        let app = build_router(state.clone());
        let uri = format!("/api/v2/daily/{date}/activity-record");
        let no_csrf =
            json_response(app.clone(), "POST", &uri, json!({}), Some(&cookie), None).await;
        assert_ne!(no_csrf.status(), StatusCode::CREATED);
        let guard = state.daily_generation_lock.lock().await;
        let busy = json_response(
            app.clone(),
            "POST",
            &uri,
            json!({}),
            Some(&cookie),
            Some(&credentials.csrf_token),
        )
        .await;
        assert_eq!(busy.status(), StatusCode::CONFLICT);
        drop(guard);
        let created = json_response(
            app.clone(),
            "POST",
            &uri,
            json!({}),
            Some(&cookie),
            Some(&credentials.csrf_token),
        )
        .await;
        let status = created.status();
        let revision = response_json(created).await;
        assert_eq!(status, StatusCode::CREATED, "{revision}");
        assert_eq!(revision["content"]["schema_version"], 2);
        assert_eq!(revision["content"]["manual_entry_ids"], json!([manual.id]));
        assert_eq!(
            revision["content"]["workstreams"][0]["activity"][0]["text"],
            "Validated the generation lifecycle."
        );
        assert!(!state.workspace.canonical_root().join("Work Log").exists());
        assert!(
            state
                .store
                .latest_generation_attempt(&profile.id, date)
                .unwrap()
                .is_none()
        );
        let duplicate = json_response(
            app.clone(),
            "POST",
            &uri,
            json!({}),
            Some(&cookie),
            Some(&credentials.csrf_token),
        )
        .await;
        assert_eq!(duplicate.status(), StatusCode::CONFLICT);
        let preview = json_response(
            app.clone(),
            "GET",
            &format!("/api/v2/daily/{date}/apply-preview"),
            json!({}),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(preview.status(), StatusCode::OK);
        let preview = response_json(preview).await;
        assert!(
            preview["next_block"]
                .as_str()
                .unwrap()
                .contains("Activity record · not AI-summarized")
        );
        let approval = json!({"expected_revision_id":preview["revision_id"],"expected_revision_content_hash":preview["revision_content_hash"],"destination_path":preview["destination_path"],"expected_old_block_hash":preview["expected_old_block_hash"],"intended_new_block_hash":preview["intended_new_block_hash"],"expected_target_exists":preview["expected_target_exists"],"expected_original_content_hash":preview["expected_original_content_hash"],"expected_updated_content_hash":preview["updated_content_hash"]});
        let applied = json_response(
            app.clone(),
            "POST",
            &format!("/api/v2/daily/{date}/apply"),
            approval.clone(),
            Some(&cookie),
            Some(&credentials.csrf_token),
        )
        .await;
        assert_eq!(applied.status(), StatusCode::OK);
        let written = std::fs::read_to_string(
            state
                .workspace
                .canonical_root()
                .join(preview["destination_path"].as_str().unwrap()),
        )
        .unwrap();
        assert!(written.contains("My own words."));
        assert!(written.contains("Validated the generation lifecycle."));
        let reapplied = json_response(
            app,
            "POST",
            &format!("/api/v2/daily/{date}/apply"),
            approval,
            Some(&cookie),
            Some(&credentials.csrf_token),
        )
        .await;
        assert_eq!(response_json(reapplied).await["idempotent"], true);
    }

    #[test]
    fn activity_record_preserves_groups_and_rejects_inferred_fields() {
        let (state, profile, date) = generation_test_state();
        let mut events = state.store.all_events().unwrap();
        events[0].metadata.insert("task_id".into(), json!("task-a"));
        let mut earlier = events[0].clone();
        earlier.id = "earlier".into();
        earlier.timestamp -= Duration::minutes(1);
        earlier.message = "Earlier decision must remain.".into();
        events.push(earlier);
        let content = llm::activity_record(&events, vec![]);
        assert_eq!(content.workstreams.len(), 1);
        assert_eq!(
            content.workstreams[0].activity[0].text,
            "Earlier decision must remain."
        );
        assert_eq!(content.workstreams[0].activity.len(), 2);
        events[1]
            .metadata
            .insert("repo".into(), json!("another-repo"));
        assert_eq!(llm::activity_record(&events, vec![]).workstreams.len(), 2);
        let revision = create_activity_record(&state, date).unwrap();
        let snapshot = revision.snapshot_id.as_deref().unwrap();
        let mut invalid = revision.content.clone();
        invalid["workstreams"][0]["outcome"] = invalid["workstreams"][0]["activity"].clone();
        assert!(
            state
                .store
                .create_proposal_revision_if_current(
                    &profile.id,
                    date,
                    Some(snapshot),
                    "structured_edit",
                    &invalid,
                    &revision.id
                )
                .is_err()
        );
        let mut missing = revision.content.clone();
        missing["workstreams"][0]["activity"] = json!([]);
        assert!(
            state
                .store
                .create_proposal_revision_if_current(
                    &profile.id,
                    date,
                    Some(snapshot),
                    "structured_edit",
                    &missing,
                    &revision.id
                )
                .is_err()
        );
        let id = state.store.snapshot_evidence(snapshot).unwrap()[0]
            .event_id
            .clone();
        state
            .store
            .decide_snapshot_evidence(snapshot, &id, "omit", None, "owner", None)
            .unwrap();
        assert!(
            !daily_apply_material(&state, date)
                .unwrap()
                .plan
                .next_block
                .contains("Validated the generation lifecycle.")
        );
    }

    #[test]
    fn activity_record_refuses_expired_evidence_and_over_limit_days() {
        let (state, profile, date) = generation_test_state();
        let ids = state
            .store
            .all_events()
            .unwrap()
            .into_iter()
            .map(|event| event.id)
            .collect::<Vec<_>>();
        state
            .store
            .create_evidence_snapshot(&profile.id, date, &ids)
            .unwrap();
        let settings = state
            .store
            .save_daily_automation_settings(&profile.id, false, "00:15", 7, 1, 30, 30, None)
            .unwrap();
        state
            .store
            .run_retention_maintenance(&settings, Utc::now() + Duration::days(2))
            .unwrap();
        assert!(
            create_activity_record(&state, date)
                .unwrap_err()
                .message
                .contains("expired")
        );
        let (state, profile, date) = generation_test_state();
        for index in 0..500 {
            state
                .store
                .insert_event(log_inbox_core::models::LogEventInput {
                    timestamp: Some("2026-09-09T10:00:00Z".parse().unwrap()),
                    source: "codex/test".into(),
                    level: None,
                    message: format!("Activity {index}"),
                    metadata: None,
                    fingerprint: None,
                })
                .unwrap();
        }
        assert!(
            create_activity_record(&state, date)
                .unwrap_err()
                .message
                .contains("500-event")
        );
        assert!(
            state
                .store
                .current_proposal_revision(&profile.id, date)
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn generation_cancellation_and_timeout_are_terminal_without_a_revision() {
        for canceled in [true, false] {
            let (state, profile, date) = generation_test_state();
            let guard = state
                .daily_generation_lock
                .clone()
                .try_lock_owned()
                .unwrap();
            let (mut attempt, _) = generation::begin(&state, date, "manual").unwrap();
            if canceled {
                state
                    .generation_cancel
                    .lock()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .1
                    .send_replace(true);
            } else {
                attempt.deadline = tokio::time::Instant::now();
            }
            assert!(
                generation::run(&state, date, false, None, attempt, guard)
                    .await
                    .is_err()
            );
            let saved = state
                .store
                .latest_generation_attempt(&profile.id, date)
                .unwrap()
                .unwrap();
            assert_eq!(
                saved["state"],
                if canceled { "canceled" } else { "timed_out" }
            );
            assert!(
                state
                    .store
                    .current_proposal_revision(&profile.id, date)
                    .unwrap()
                    .is_none()
            );
            assert!(state.store.active_generation_attempt().unwrap().is_none());
            assert!(state.daily_generation_lock.try_lock().is_ok());
        }
    }

    #[test]
    fn apply_preview_includes_untouched_evidence_and_honors_omissions() {
        let (state, profile, date) = generation_test_state();
        state
            .store
            .freeze_daily_template(&profile.id, date, None)
            .unwrap();
        let ids = state
            .store
            .all_events()
            .unwrap()
            .into_iter()
            .map(|e| e.id)
            .collect::<Vec<_>>();
        let snapshot = state
            .store
            .create_evidence_snapshot(&profile.id, date, &ids)
            .unwrap();
        state.store.create_proposal_revision(&profile.id,date,Some(&snapshot.id),"generated",&json!({
            "schema_version":1,"manual_entry_ids":[],"open_questions":[],
            "workstreams":[{"id":"work","title":"Work","evidence_event_ids":ids,
                "outcome":[{"text":"Validated the generation lifecycle.","evidence_event_ids":ids}]}]
        })).unwrap();
        let included = daily_apply_material(&state, date).unwrap();
        assert!(
            included
                .plan
                .next_block
                .contains("Validated the generation lifecycle.")
        );
        assert!(
            state.store.snapshot_evidence(&snapshot.id).unwrap()[0]
                .disposition
                .is_none()
        );
        state
            .store
            .decide_snapshot_evidence(&snapshot.id, &ids[0], "omit", None, "owner", None)
            .unwrap();
        let omitted = daily_apply_material(&state, date).unwrap();
        assert!(
            !omitted
                .plan
                .next_block
                .contains("Validated the generation lifecycle.")
        );
    }

    #[tokio::test]
    async fn generation_gate_skips_scheduler_without_creating_attempts() {
        let (state, _, date) = generation_test_state();
        let _guard = state.daily_generation_lock.lock().await;
        assert_eq!(
            generate_daily_candidate(&state, date, false, None)
                .await
                .unwrap_err()
                .status,
            StatusCode::CONFLICT
        );
        reconcile_daily_schedule(&state, Utc::now()).await.unwrap();
        assert!(state.store.active_generation_attempt().unwrap().is_none());
    }

    #[test]
    fn dropped_generation_marks_day_interrupted_and_saving_rejects_pending_cancel() {
        let (state, profile, date) = generation_test_state();
        let (attempt, _) = generation::begin(&state, date, "manual").unwrap();
        state
            .store
            .set_daily_generation_status(&profile.id, date, "running")
            .unwrap();
        state
            .generation_cancel
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .1
            .send_replace(true);
        assert!(attempt.stage("saving").is_err());
        drop(attempt);
        assert_eq!(
            state
                .store
                .latest_generation_attempt(&profile.id, date)
                .unwrap()
                .unwrap()["state"],
            "interrupted"
        );
        assert_eq!(
            state
                .store
                .daily_day(&profile.id, date)
                .unwrap()
                .unwrap()
                .generation_status,
            "failed"
        );
    }

    #[test]
    fn malformed_reference_snapshot_is_rejected_before_model_work_and_exposes_recovery() {
        let (state, profile, date) = generation_test_state();
        let (attempt, _) = generation::begin(&state, date, "manual").unwrap();
        let result = preflight_reference_context(
            &json!({"schema_version":1,"workstream_links":{"repo:alpha":["not a canonical wikilink"]}}),
        );
        assert!(result.is_err());
        assert_eq!(attempt.finish(&result).unwrap(), "failed");
        let saved = state
            .store
            .latest_generation_attempt(&profile.id, date)
            .unwrap()
            .unwrap();
        assert_eq!(saved["failure_code"], "reference_context_invalid");
        assert_eq!(
            saved["recovery_actions"],
            json!(["retry_without_references"])
        );
        assert_eq!(saved["completed_groups"], 0);
        assert!(
            state
                .store
                .current_proposal_revision(&profile.id, date)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn generation_database_retry_budget_is_shared_and_stops_on_deadline_or_nonbusy_errors() {
        let busy = || {
            anyhow::Error::from(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
                None,
            ))
        };
        let budget = Mutex::new(0);
        assert_eq!(
            generation::database_error(busy()).failure_code,
            Some("database_busy")
        );
        assert_eq!(
            generation::database_error(anyhow::anyhow!("template changed")).failure_code,
            None
        );
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(60);
        let mut calls = 0;
        let value = generation::save_with_retries("test", deadline, &budget, || {
            calls += 1;
            if calls < 3 { Err(busy()) } else { Ok(42) }
        })
        .unwrap();
        assert_eq!(value, 42);
        assert_eq!(calls, 3);
        let mut exhausted_calls = 0;
        let error = generation::save_with_retries::<()>("test", deadline, &budget, || {
            exhausted_calls += 1;
            Err(busy())
        })
        .unwrap_err();
        assert_eq!(error.failure_code, Some("database_busy"));
        assert_eq!(exhausted_calls, 1);
        let mut expired_calls = 0;
        assert!(
            generation::save_with_retries::<()>(
                "test",
                tokio::time::Instant::now(),
                &Mutex::new(0),
                || {
                    expired_calls += 1;
                    Err(busy())
                }
            )
            .is_err()
        );
        assert_eq!(expired_calls, 1);
        let mut invalid_calls = 0;
        assert!(
            generation::save_with_retries::<()>("test", deadline, &Mutex::new(0), || {
                invalid_calls += 1;
                anyhow::bail!("invalid snapshot")
            })
            .is_err()
        );
        assert_eq!(invalid_calls, 1);
    }

    #[tokio::test]
    async fn cancel_endpoint_requires_csrf_and_refuses_cancellation_after_saving_starts() {
        let (state, _, date) = generation_test_state();
        let credentials = generate_session_credentials();
        state
            .store
            .create_dashboard_session(
                &credentials,
                &["draft:generate".to_owned(), "logs:read".to_owned()],
                Utc::now(),
                Duration::hours(1),
                Duration::hours(1),
            )
            .unwrap();
        let cookie = format!("log_inbox_session={}", credentials.session_token);
        let app = build_router(state.clone());
        for saving in [false, true] {
            let (attempt, value) = generation::begin(&state, date, "manual").unwrap();
            if saving {
                attempt.stage("saving").unwrap();
            }
            let uri = format!(
                "/api/v2/daily/{date}/generation/{}/cancel",
                value["id"].as_str().unwrap()
            );
            let unauthorized =
                json_response(app.clone(), "POST", &uri, json!({}), Some(&cookie), None).await;
            assert_ne!(unauthorized.status(), StatusCode::OK);
            let response = json_response(
                app.clone(),
                "POST",
                &uri,
                json!({}),
                Some(&cookie),
                Some(&credentials.csrf_token),
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response_json(response).await["cancel_requested"], !saving);
            assert_eq!(*attempt.cancel.borrow(), !saving);
            drop(attempt);
        }
    }

    #[tokio::test]
    async fn source_based_api_default_ignores_provider_and_freezes_mode() {
        let (mut state, profile, date) = generation_test_state();
        state.llm_config = Some(llm::LlmConfig::for_test("http://127.0.0.1:1"));
        std::fs::create_dir_all(state.workspace.canonical_root().join("Products")).unwrap();
        std::fs::write(
            state.workspace.canonical_root().join("Products/Alpha.md"),
            "# Alpha\nReference background must not become a source fact.",
        )
        .unwrap();
        state
            .store
            .save_knowledge_collection(
                None,
                &profile.id,
                "Products",
                "Reviewed navigation",
                &["Products".to_owned()],
                &[],
                true,
                None,
            )
            .unwrap();
        let credentials = generate_session_credentials();
        state
            .store
            .create_dashboard_session(
                &credentials,
                &["draft:generate".into(), "logs:read".into()],
                Utc::now(),
                Duration::hours(1),
                Duration::hours(1),
            )
            .unwrap();
        let cookie = format!("log_inbox_session={}", credentials.session_token);
        let app = build_router(state.clone());
        let uri = format!("/api/v2/daily/{date}/generate");
        let rejected = json_response(
            app.clone(),
            "POST",
            &uri,
            json!({"model":"test"}),
            Some(&cookie),
            Some(&credentials.csrf_token),
        )
        .await;
        assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
        let response = json_response(
            app.clone(),
            "POST",
            &uri,
            json!({}),
            Some(&cookie),
            Some(&credentials.csrf_token),
        )
        .await;
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        assert_eq!(
            response_json(response).await["attempt"]["model_selection"]["preparation_mode"],
            "source_based"
        );
        wait_for_generation(&app, &cookie, &date.to_string()).await;
        let first = state
            .store
            .current_proposal_revision(&profile.id, date)
            .unwrap()
            .unwrap();
        assert_eq!(
            revision_preparation_mode(&state, &first.id).unwrap(),
            llm::PreparationMode::SourceBased
        );
        let context = state
            .store
            .proposal_context_snapshot(&first.id)
            .unwrap()
            .unwrap();
        assert_eq!(context.payload["preparation_mode"], "source_based");
        let response = json_response(
            app.clone(),
            "POST",
            &uri,
            json!({}),
            Some(&cookie),
            Some(&credentials.csrf_token),
        )
        .await;
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        wait_for_generation(&app, &cookie, &date.to_string()).await;
        assert_eq!(
            state
                .store
                .current_proposal_revision(&profile.id, date)
                .unwrap()
                .unwrap()
                .id,
            first.id
        );
        let comparison_response = json_response(
            app.clone(),
            "POST",
            &format!("/api/v2/daily/{date}/context-comparisons"),
            json!({"expected_revision_id":first.id}),
            Some(&cookie),
            Some(&credentials.csrf_token),
        )
        .await;
        assert_eq!(
            comparison_response.status(),
            StatusCode::OK,
            "{}",
            response_json(comparison_response).await
        );
        let comparison = state
            .store
            .context_comparison_for_revision(&first.id)
            .unwrap()
            .unwrap();
        assert_eq!(
            state
                .store
                .generation_comparison_provenance(&comparison.id)
                .unwrap()
                .unwrap()["preparation_mode"],
            "source_based"
        );
        let left: DailyRevisionContent = comparison.arm_a_content.clone();
        let right: DailyRevisionContent = comparison.arm_b_content.clone();
        assert_eq!(
            left.workstreams
                .iter()
                .map(|w| (&w.id, &w.evidence_event_ids))
                .collect::<Vec<_>>(),
            right
                .workstreams
                .iter()
                .map(|w| (&w.id, &w.evidence_event_ids))
                .collect::<Vec<_>>()
        );
        assert_ne!(
            left.workstreams[0].canonical_links,
            right.workstreams[0].canonical_links
        );
        let response = json_response(
            app.clone(),
            "POST",
            &uri,
            json!({"preparation_mode":"semantic"}),
            Some(&cookie),
            Some(&credentials.csrf_token),
        )
        .await;
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let attempt = state
                    .store
                    .latest_generation_attempt(&profile.id, date)
                    .unwrap()
                    .unwrap();
                if attempt["state"] != "running" {
                    assert_eq!(attempt["state"], "failed");
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            state
                .store
                .current_proposal_revision(&profile.id, date)
                .unwrap()
                .unwrap()
                .id,
            first.id
        );
        // A source-contract upgrade must also retain historical provenance on
        // a safe manual-only amendment after the event has expired.
        let mut historical = state
            .store
            .generation_revision_provenance(&first.id)
            .unwrap()
            .unwrap();
        historical["fingerprint"] = json!("prior-source-contract");
        rusqlite::Connection::open(state.store.database_path()).unwrap().execute("UPDATE generation_provenance SET provenance_json=?2 WHERE kind='revision' AND record_id=?1", rusqlite::params![first.id, serde_json::to_string(&historical).unwrap()]).unwrap();
        let snapshot = state
            .store
            .evidence_snapshot(first.snapshot_id.as_deref().unwrap())
            .unwrap()
            .unwrap();
        let connection = rusqlite::Connection::open(state.store.database_path()).unwrap();
        connection
            .pragma_update(None, "foreign_keys", "ON")
            .unwrap();
        for event_id in &snapshot.event_ids {
            connection
                .execute("DELETE FROM log_events WHERE id=?1", [event_id])
                .unwrap();
        }
        state
            .store
            .create_manual_daily_entry(&profile.id, date, "Owner context after source expiry", &[])
            .unwrap();
        let response = json_response(
            app.clone(),
            "POST",
            &uri,
            json!({}),
            Some(&cookie),
            Some(&credentials.csrf_token),
        )
        .await;
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        wait_for_generation(&app, &cookie, &date.to_string()).await;
        let amended = state
            .store
            .current_proposal_revision(&profile.id, date)
            .unwrap()
            .unwrap();
        assert_eq!(amended.origin, "structured_edit");
        assert_eq!(
            state
                .store
                .generation_revision_provenance(&amended.id)
                .unwrap(),
            Some(historical)
        );
    }

    #[tokio::test]
    async fn model_failures_persist_actionable_codes_without_response_content() {
        for (reason, content, expected_code) in [
            (
                "length",
                "private-provider-output",
                "model_output_truncated",
            ),
            (
                "stop",
                "{\"private-provider-field\":\"private-provider-output\"}",
                "model_schema_invalid",
            ),
        ] {
            let (mut state, profile, date) = generation_test_state();
            let model = Router::new().route("/chat/completions", post(move |Json(body): Json<Value>| async move {
                let prompt = body["messages"][1]["content"].as_str().unwrap();
                if prompt.starts_with("Stage: topic partition") {
                    return Json(generation_model_response(&body));
                }
                assert!(prompt.starts_with("Stage: daily recap"));
                Json(json!({"choices":[{"finish_reason":reason,"message":{"content":content}}],"usage":{"prompt_tokens":100,"completion_tokens":512}}))
            }));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            state.llm_config = Some(llm::LlmConfig::for_test(&format!(
                "http://{}",
                listener.local_addr().unwrap()
            )));
            let server = tokio::spawn(async move {
                axum::serve(listener, model).await.unwrap();
            });
            let error = generate_daily_candidate(&state, date, false, None)
                .await
                .unwrap_err();
            assert_eq!(error.failure_code, Some(expected_code));
            let attempt = state
                .store
                .latest_generation_attempt(&profile.id, date)
                .unwrap()
                .unwrap();
            assert_eq!(attempt["failure_code"], expected_code);
            assert_eq!(attempt["error"], error.message);
            assert!(!error.message.contains("private-provider"));
            assert!(error.message.contains("No existing draft was replaced."));
            assert!(
                state
                    .store
                    .current_proposal_revision(&profile.id, date)
                    .unwrap()
                    .is_none()
            );
            server.abort();
        }
    }

    #[tokio::test]
    async fn model_switch_regenerates_and_attempt_selection_is_frozen() {
        let (mut state, profile, date) = generation_test_state();
        let captured = Arc::new(Mutex::new(Vec::<String>::new()));
        let model = Router::new().route(
            "/chat/completions",
            post({
                let captured = captured.clone();
                move |Json(body): Json<Value>| {
                    captured
                        .lock()
                        .unwrap()
                        .push(body["model"].as_str().unwrap().to_owned());
                    async move { Json(generation_model_response(&body)) }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        state.llm_config = Some(llm::LlmConfig::for_test(&format!(
            "http://{}",
            listener.local_addr().unwrap()
        )));
        let server = tokio::spawn(async move {
            axum::serve(listener, model).await.unwrap();
        });
        let first = generate_daily_candidate(&state, date, false, None)
            .await
            .unwrap();
        let reused = generate_daily_candidate(&state, date, false, None)
            .await
            .unwrap();
        assert_eq!(first.id, reused.id);
        assert_eq!(*captured.lock().unwrap(), vec!["test"]);
        state.llm_config.as_mut().unwrap().model = "second".to_owned();
        let second = generate_daily_candidate(&state, date, false, None)
            .await
            .unwrap();
        assert_ne!(first.id, second.id);
        assert_eq!(
            state
                .store
                .generation_revision_provenance(&second.id)
                .unwrap()
                .unwrap()["model"],
            "second"
        );
        let selected = generation::resolve_for_day(&state, date, None, None)
            .await
            .unwrap();
        let guard = state
            .daily_generation_lock
            .clone()
            .try_lock_owned()
            .unwrap();
        let (mut attempt, _) = generation::begin(&state, date, "manual").unwrap();
        attempt.preparation_mode = llm::PreparationMode::Semantic;
        attempt.capture_model(selected).unwrap();
        state.llm_config.as_mut().unwrap().model = "third".to_owned();
        let frozen = generation::run(&state, date, false, None, attempt, guard)
            .await
            .unwrap();
        assert_eq!(frozen.id, second.id);
        // Structured edits inherit the actual model and a model-only change cannot replace them.
        let context = state
            .store
            .proposal_context_snapshot(&second.id)
            .unwrap()
            .unwrap();
        let edited = state
            .store
            .create_proposal_revision_if_current_with_context(
                &profile.id,
                date,
                second.snapshot_id.as_deref(),
                &context.id,
                "structured_edit",
                &second.content,
                &second.id,
            )
            .unwrap();
        let failure = generate_daily_candidate(&state, date, false, None)
            .await
            .unwrap_err();
        assert!(failure.message.contains("current candidate has edits"));
        assert_eq!(
            state
                .store
                .current_proposal_revision(&profile.id, date)
                .unwrap()
                .unwrap()
                .id,
            edited.id
        );
        let third = generate_daily_candidate(&state, date, true, None)
            .await
            .unwrap();
        assert_eq!(
            state
                .store
                .generation_revision_provenance(&third.id)
                .unwrap()
                .unwrap()["model"],
            "third"
        );
        assert_eq!(*captured.lock().unwrap(), vec!["test", "second", "third"]);
        server.abort();
    }

    #[tokio::test]
    async fn owner_fact_edits_drop_only_changed_source_map_through_http() {
        let (state, profile, date) = generation_test_state();
        let event_id = state
            .store
            .get_events_between(
                "2026-09-09T00:00:00Z".parse().unwrap(),
                "2026-09-10T00:00:00Z".parse().unwrap(),
                500,
            )
            .unwrap()
            .events[0]
            .id
            .clone();
        let snapshot = state
            .store
            .create_evidence_snapshot(&profile.id, date, std::slice::from_ref(&event_id))
            .unwrap();
        let content = json!({"schema_version":1,"manual_entry_ids":[],"open_questions":[],"workstreams":[{
            "id":"work","title":"Reviewed work","evidence_event_ids":[event_id],"canonical_links":[],
            "outcome":[{"text":"Reported outcome.","evidence_event_ids":[event_id],"source_clauses":[{"text":"Reported outcome.","evidence_event_id":event_id}]}],
            "validation":[{"text":"Reported check.","evidence_event_ids":[event_id],"source_clauses":[{"text":"Reported check.","evidence_event_id":event_id}]}],
            "reported_history":[{"original_field":"validation","fact":{"text":"Reported check.","evidence_event_ids":[event_id],"source_clauses":[{"text":"Reported check.","evidence_event_id":event_id}]}}],
            "decision":[],"trade_off":[],"blocker":[],"follow_up":[]
        }]});
        let revision = state
            .store
            .create_proposal_revision(&profile.id, date, Some(&snapshot.id), "generated", &content)
            .unwrap();
        let credentials = generate_session_credentials();
        state
            .store
            .create_dashboard_session(
                &credentials,
                &["logs:read".into(), "review:write".into()],
                Utc::now(),
                Duration::hours(1),
                Duration::hours(1),
            )
            .unwrap();
        let cookie = format!("log_inbox_session={}", credentials.session_token);
        let app = build_router(state.clone());
        let mut tampered = content.clone();
        tampered["workstreams"][0]["reported_history"] = json!([]);
        let rejected = json_response(
            app.clone(),
            "PUT",
            &format!("/api/v2/daily/{date}/candidate"),
            json!({"expected_revision_id":revision.id,"content":tampered}),
            Some(&cookie),
            Some(&credentials.csrf_token),
        )
        .await;
        assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
        let mut edited = content;
        edited["workstreams"][0]["outcome"][0]["text"] = json!("Owner clarified the outcome.");
        let rejected = json_response(
            app.clone(),
            "PUT",
            &format!("/api/v2/daily/{date}/candidate"),
            json!({"expected_revision_id":revision.id,"content":edited}),
            Some(&cookie),
            Some(&credentials.csrf_token),
        )
        .await;
        assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            state
                .store
                .current_proposal_revision(&profile.id, date)
                .unwrap()
                .unwrap()
                .id,
            revision.id
        );
        edited["workstreams"][0]["outcome"][0]
            .as_object_mut()
            .unwrap()
            .remove("source_clauses");
        let saved = json_response(
            app,
            "PUT",
            &format!("/api/v2/daily/{date}/candidate"),
            json!({"expected_revision_id":revision.id,"content":edited}),
            Some(&cookie),
            Some(&credentials.csrf_token),
        )
        .await;
        assert_eq!(saved.status(), StatusCode::OK);
        let saved = response_json(saved).await;
        assert_eq!(
            saved["content"]["workstreams"][0]["reported_history"],
            edited["workstreams"][0]["reported_history"]
        );

        assert_eq!(
            saved["content"]["workstreams"][0]["outcome"][0]["text"],
            "Owner clarified the outcome."
        );
        assert!(
            saved["content"]["workstreams"][0]["outcome"][0]
                .get("source_clauses")
                .is_none()
        );
        assert_eq!(
            saved["content"]["workstreams"][0]["validation"][0]["source_clauses"],
            edited["workstreams"][0]["validation"][0]["source_clauses"]
        );
    }

    #[tokio::test]
    async fn retained_content_overflow_preserves_draft_before_either_mode_requests_inference() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let requests = Arc::new(AtomicUsize::new(0));
        let captured = requests.clone();
        let model = Router::new().route(
            "/chat/completions",
            post(move || {
                captured.fetch_add(1, Ordering::SeqCst);
                async { StatusCode::INTERNAL_SERVER_ERROR }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (mut state, profile, date) = generation_test_state();
        // Preparing this much evidence is slow in a debug build under load.
        state.llm_config = Some(
            llm::LlmConfig::for_test(&format!("http://{}", listener.local_addr().unwrap()))
                .with_test_timeout(120),
        );
        let server = tokio::spawn(async move { axum::serve(listener, model).await.unwrap() });
        let guard = state
            .daily_generation_lock
            .clone()
            .try_lock_owned()
            .unwrap();
        let (mut attempt, _) = generation::begin(&state, date, "manual").unwrap();
        attempt.preparation_mode = llm::PreparationMode::SourceBased;
        let previous = generation::run(&state, date, false, None, attempt, guard)
            .await
            .unwrap();
        for index in 0..260 {
            state
                .store
                .insert_event(log_inbox_core::models::LogEventInput {
                    timestamp: Some(
                        date.and_hms_opt(12, 0, 0).unwrap().and_utc() + Duration::seconds(index),
                    ),
                    source: "codex/test".into(),
                    level: None,
                    message: "x".repeat(1024),
                    metadata: Some(
                        serde_json::from_value(json!({"repo":"alpha","task_id":"retained"}))
                            .unwrap(),
                    ),
                    fingerprint: None,
                })
                .unwrap();
        }
        for mode in [
            llm::PreparationMode::SourceBased,
            llm::PreparationMode::Semantic,
        ] {
            let guard = state
                .daily_generation_lock
                .clone()
                .try_lock_owned()
                .unwrap();
            let (mut attempt, _) = generation::begin(&state, date, "manual").unwrap();
            attempt.preparation_mode = mode;
            let error = generation::run(&state, date, true, None, attempt, guard)
                .await
                .unwrap_err();
            assert_eq!(error.failure_code, Some("source_evidence_unrepresentable"));
            assert_eq!(
                state
                    .store
                    .current_proposal_revision(&profile.id, date)
                    .unwrap()
                    .unwrap()
                    .id,
                previous.id
            );
            let attempt = state
                .store
                .latest_generation_attempt(&profile.id, date)
                .unwrap()
                .unwrap();
            assert_eq!(attempt["failure_code"], "source_evidence_unrepresentable");
        }
        assert_eq!(requests.load(Ordering::SeqCst), 0);
        server.abort();
    }

    #[tokio::test]
    async fn source_limit_failure_preserves_previous_draft_and_records_source_recovery() {
        let (state, profile, date) = generation_test_state();
        let guard = state
            .daily_generation_lock
            .clone()
            .try_lock_owned()
            .unwrap();
        let (mut attempt, _) = generation::begin(&state, date, "manual").unwrap();
        attempt.preparation_mode = llm::PreparationMode::SourceBased;
        let previous = generation::run(&state, date, false, None, attempt, guard)
            .await
            .unwrap();
        state
            .store
            .insert_event(log_inbox_core::models::LogEventInput {
                timestamp: Some("2026-09-09T12:00:00Z".parse().unwrap()),
                source: "codex/test".into(),
                level: None,
                message: format!(
                    "Short report. {} but acceptance remains pending",
                    "界".repeat(1025)
                ),
                metadata: None,
                fingerprint: None,
            })
            .unwrap();
        let guard = state
            .daily_generation_lock
            .clone()
            .try_lock_owned()
            .unwrap();
        let (mut attempt, _) = generation::begin(&state, date, "manual").unwrap();
        attempt.preparation_mode = llm::PreparationMode::SourceBased;
        let error = generation::run(&state, date, true, None, attempt, guard)
            .await
            .unwrap_err();
        assert_eq!(error.failure_code, Some("source_evidence_unrepresentable"));
        let attempt = state
            .store
            .latest_generation_attempt(&profile.id, date)
            .unwrap()
            .unwrap();
        assert_eq!(attempt["failure_code"], "source_evidence_unrepresentable");
        assert_eq!(attempt["state"], "failed");
        assert_eq!(
            state
                .store
                .current_proposal_revision(&profile.id, date)
                .unwrap()
                .unwrap()
                .id,
            previous.id
        );
    }

    #[tokio::test]
    async fn packed_source_clauses_follow_evidence_review_through_apply_and_restart() {
        const ALPHA: &str = "Alpha validation passed with complete local verification for the explicitly described synthetic investigation scope and with every reported qualification retained because this long source report must survive review and exclusion without being clipped or paraphrased even when it exceeds the previous short fact limit but this report does not establish provider acceptance and the broader live validation gate remains pending.";
        const BETA: &str = "Beta validation passed.";
        for disposition in ["omit", "duplicate_of", "superseded_by"] {
            let (mut state, profile, date) = generation_test_state();
            let mut ids = Vec::new();
            for (timestamp, text) in [
                ("2026-09-09T11:00:00Z", ALPHA),
                ("2026-09-09T12:00:00Z", BETA),
            ] {
                ids.push(
                    state
                        .store
                        .insert_event(log_inbox_core::models::LogEventInput {
                            timestamp: Some(timestamp.parse().unwrap()),
                            source: "codex/test".into(),
                            level: None,
                            message: "Reported a scoped validation result.".into(),
                            metadata: Some(
                                serde_json::from_value(json!({"repo":"alpha", "task_id":"packed-source-review", "tests":[text]}))
                                    .unwrap(),
                            ),
                            fingerprint: None,
                        })
                        .unwrap()
                        .id,
                );
            }
            // This regression exercises source-clause filtering. Human summaries
            // intentionally receive only the latest report per workstream.
            let guard = state
                .daily_generation_lock
                .clone()
                .try_lock_owned()
                .unwrap();
            let (mut attempt, _) = generation::begin(&state, date, "manual").unwrap();
            attempt.preparation_mode = llm::PreparationMode::SourceBased;
            let revision = generation::run(&state, date, false, None, attempt, guard)
                .await
                .unwrap();
            let packed_stream = revision.content["workstreams"]
                .as_array()
                .unwrap()
                .iter()
                .find(|stream| !stream["validation"].as_array().unwrap().is_empty())
                .unwrap();
            let validations = packed_stream["validation"].as_array().unwrap();
            assert_eq!(
                validations.len(),
                1,
                "The regression must exercise a packed fact."
            );
            assert!(
                validations[0]["text"].as_str().unwrap().contains(ALPHA),
                "{validations:?}"
            );
            assert!(
                validations[0]["text"].as_str().unwrap().contains(BETA),
                "{validations:?}"
            );
            assert_eq!(
                validations[0]["source_clauses"].as_array().unwrap().len(),
                2
            );
            let credentials = generate_session_credentials();
            state
                .store
                .create_dashboard_session(
                    &credentials,
                    &[
                        "logs:read".into(),
                        "review:write".into(),
                        "vault:write".into(),
                    ],
                    Utc::now(),
                    Duration::hours(1),
                    Duration::hours(1),
                )
                .unwrap();
            let cookie = format!("log_inbox_session={}", credentials.session_token);
            let csrf = &credentials.csrf_token;
            let uri = format!("/api/v2/daily/{date}");
            let app = build_router(state.clone());
            let snapshot = state
                .store
                .snapshot_evidence(revision.snapshot_id.as_deref().unwrap())
                .unwrap();
            for evidence in snapshot {
                let response = json_response(app.clone(), "PUT", &format!("{uri}/evidence/{}", evidence.event_id),
                    json!({"expected_revision_id":revision.id,"disposition":"include","related_event_id":null,"reason":null}),
                    Some(&cookie), Some(csrf)).await;
                assert_eq!(response.status(), StatusCode::OK);
            }
            let initial = response_json(
                json_response(app.clone(), "GET", &uri, json!({}), Some(&cookie), None).await,
            )
            .await;
            assert!(
                initial["preview_markdown"]
                    .as_str()
                    .unwrap()
                    .contains(ALPHA)
            );
            assert!(initial["preview_markdown"].as_str().unwrap().contains(BETA));
            let stale_preview = response_json(
                json_response(
                    app.clone(),
                    "GET",
                    &format!("{uri}/apply-preview"),
                    json!({}),
                    Some(&cookie),
                    None,
                )
                .await,
            )
            .await;
            let related = if disposition == "omit" {
                Value::Null
            } else {
                json!(ids[1])
            };
            let response = json_response(app.clone(), "PUT", &format!("{uri}/evidence/{}", ids[0]),
                json!({"expected_revision_id":revision.id,"disposition":disposition,"related_event_id":related,"reason":"Reviewed source relationship"}),
                Some(&cookie), Some(csrf)).await;
            assert_eq!(response.status(), StatusCode::OK, "{disposition}");
            let reviewed = response_json(
                json_response(app.clone(), "GET", &uri, json!({}), Some(&cookie), None).await,
            )
            .await;
            assert_eq!(
                reviewed["current_revision"]["id"],
                initial["current_revision"]["id"]
            );
            let stale_approval = json!({"expected_revision_id":stale_preview["revision_id"],"expected_revision_content_hash":stale_preview["revision_content_hash"],"expected_review_projection_hash":stale_preview["review_projection_hash"],"destination_path":stale_preview["destination_path"],"expected_old_block_hash":stale_preview["expected_old_block_hash"],"intended_new_block_hash":stale_preview["intended_new_block_hash"],"expected_target_exists":stale_preview["expected_target_exists"],"expected_original_content_hash":stale_preview["expected_original_content_hash"],"expected_updated_content_hash":stale_preview["updated_content_hash"]});
            let rejected = json_response(
                app.clone(),
                "POST",
                &format!("{uri}/apply"),
                stale_approval,
                Some(&cookie),
                Some(csrf),
            )
            .await;
            assert_eq!(
                rejected.status(),
                StatusCode::CONFLICT,
                "same-revision disposition changes require fresh Apply approval"
            );
            // Copy uses this exact server-returned preview_markdown value.
            let copy_markdown = reviewed["preview_markdown"].as_str().unwrap();
            assert!(
                !copy_markdown.contains(ALPHA),
                "{disposition}: {copy_markdown}"
            );
            assert!(
                copy_markdown.contains(BETA),
                "{disposition}: {copy_markdown}"
            );
            let response = json_response(
                app.clone(),
                "GET",
                &format!("{uri}/apply-preview"),
                json!({}),
                Some(&cookie),
                None,
            )
            .await;
            let status = response.status();
            let preview = response_json(response).await;
            assert_eq!(status, StatusCode::OK, "{preview}");
            assert!(!preview["next_block"].as_str().unwrap().contains(ALPHA));
            assert!(preview["next_block"].as_str().unwrap().contains(BETA));
            let response = json_response(app, "POST", &format!("{uri}/apply"), json!({
                "expected_revision_id":preview["revision_id"], "expected_review_projection_hash":preview["review_projection_hash"], "expected_revision_content_hash":preview["revision_content_hash"],
                "destination_path":preview["destination_path"], "expected_old_block_hash":preview["expected_old_block_hash"],
                "intended_new_block_hash":preview["intended_new_block_hash"], "expected_target_exists":preview["expected_target_exists"],
                "expected_original_content_hash":preview["expected_original_content_hash"], "expected_updated_content_hash":preview["updated_content_hash"]
            }), Some(&cookie), Some(csrf)).await;
            assert_eq!(response.status(), StatusCode::OK);
            let target = state
                .workspace
                .canonical_root()
                .join(preview["destination_path"].as_str().unwrap());
            let written = std::fs::read_to_string(&target).unwrap();
            assert!(!written.contains(ALPHA));
            assert!(written.contains(BETA));
            state.store = Store::open(state.store.database_path().to_path_buf()).unwrap();
            let restarted = build_router(state.clone());
            let restored = response_json(
                json_response(restarted, "GET", &uri, json!({}), Some(&cookie), None).await,
            )
            .await;
            assert_eq!(restored["day"]["review_status"], "applied");
            assert!(
                !restored["preview_markdown"]
                    .as_str()
                    .unwrap()
                    .contains(ALPHA)
            );
            assert!(
                restored["preview_markdown"]
                    .as_str()
                    .unwrap()
                    .contains(BETA)
            );
            assert_eq!(std::fs::read_to_string(target).unwrap(), written);
            let retained = state
                .store
                .current_proposal_revision(&profile.id, date)
                .unwrap()
                .unwrap();
            assert!(
                retained.content["workstreams"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|stream| stream["id"] == packed_stream["id"])
                    .unwrap()["validation"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains(ALPHA),
                "Review filters visible clauses without rewriting the frozen revision."
            );
        }
    }

    #[tokio::test]
    async fn pending_model_cancellation_timeout_and_concurrent_edit_preserve_existing_revision() {
        for scenario in ["cancel", "timeout", "edit", "without_references"] {
            let (mut state, profile, date) = generation_test_state();
            let captured = Arc::new(Mutex::new(None::<Value>));
            let collection = state
                .store
                .save_knowledge_collection(
                    None,
                    &profile.id,
                    "Product notes",
                    "Reference context",
                    &["notes".to_owned()],
                    &[],
                    true,
                    None,
                )
                .unwrap();
            std::fs::create_dir_all(state.workspace.canonical_root().join("notes")).unwrap();
            std::fs::write(
                state.workspace.canonical_root().join("notes/alpha.md"),
                "# Alpha\nReference excerpt must not leak into evidence-only generation.\n",
            )
            .unwrap();
            let entered = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new(tokio::sync::Notify::new());
            let model = Router::new().route(
                "/chat/completions",
                post({
                    let entered = entered.clone();
                    let release = release.clone();
                    let captured = captured.clone();
                    move |Json(body): Json<Value>| {
                        let entered = entered.clone();
                        let release = release.clone();
                        let captured = captured.clone();
                        async move {
                            if body["messages"][1]["content"]
                                .as_str()
                                .unwrap()
                                .starts_with("Stage: topic partition")
                            {
                                return Json(generation_model_response(&body));
                            }
                            *captured.lock().unwrap() = Some(body.clone());
                            assert!(
                                body["messages"][1]["content"]
                                    .as_str()
                                    .unwrap()
                                    .starts_with("Stage: daily recap")
                            );
                            entered.notify_one();
                            release.notified().await;
                            Json(generation_model_response(&body))
                        }
                    }
                }),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            state.llm_config = Some(llm::LlmConfig::for_test(&format!(
                "http://{}",
                listener.local_addr().unwrap()
            )));
            let server = tokio::spawn(async move {
                axum::serve(listener, model).await.unwrap();
            });
            let note = state
                .store
                .create_manual_daily_entry(
                    &profile.id,
                    date,
                    "Owner note preserved during generation.",
                    &[],
                )
                .unwrap();
            let content = json!({"schema_version":1,"workstreams":[],"manual_entry_ids":[note.id],"open_questions":[]});
            let original = state
                .store
                .create_proposal_revision(&profile.id, date, None, "generated", &content)
                .unwrap();
            let mut preserved = original.id;
            let broken_mapping = if scenario == "without_references" {
                let mapping = state
                    .store
                    .save_context_mapping(&ContextMapping {
                        id: String::new(),
                        workspace_id: profile.id.clone(),
                        selectors: vec![LinkSelector {
                            field: "repo".to_owned(),
                            operator: "exact".to_owned(),
                            value: "alpha".to_owned(),
                        }],
                        canonical_note_path: "outside/missing.md".to_owned(),
                        enabled: true,
                        source_identity: None,
                        source_digest: None,
                        created_at: DateTime::<Utc>::UNIX_EPOCH,
                        updated_at: DateTime::<Utc>::UNIX_EPOCH,
                    })
                    .unwrap();
                let guard = state
                    .daily_generation_lock
                    .clone()
                    .try_lock_owned()
                    .unwrap();
                let (attempt, _) = generation::begin(&state, date, "manual").unwrap();
                let error = generation::run(&state, date, false, None, attempt, guard)
                    .await
                    .unwrap_err();
                assert_eq!(error.failure_code, Some("reference_context_invalid"));
                assert!(
                    captured.lock().unwrap().is_none(),
                    "bad reference config must fail before a model call"
                );
                assert_eq!(
                    state
                        .store
                        .current_proposal_revision(&profile.id, date)
                        .unwrap()
                        .unwrap()
                        .id,
                    preserved
                );
                Some(mapping)
            } else {
                None
            };
            let credentials = generate_session_credentials();
            state
                .store
                .create_dashboard_session(
                    &credentials,
                    &["draft:generate".to_owned(), "logs:read".to_owned()],
                    Utc::now(),
                    Duration::hours(1),
                    Duration::hours(1),
                )
                .unwrap();
            let guard = state
                .daily_generation_lock
                .clone()
                .try_lock_owned()
                .unwrap();
            let mode = if scenario == "without_references" {
                generation::ReferenceMode::None
            } else {
                generation::ReferenceMode::Configured
            };
            let (mut attempt, value) =
                generation::begin_with_references(&state, date, "manual", mode).unwrap();
            attempt.preparation_mode = llm::PreparationMode::Semantic;
            if scenario == "timeout" {
                // Start the timeout only after proving the model request is pending.
                // Paused Tokio time makes this independent of parallel SQLite/test load.
                attempt.deadline =
                    tokio::time::Instant::now() + std::time::Duration::from_secs(3600);
            }
            let worker_state = state.clone();
            let worker = tokio::spawn(async move {
                generation::run(&worker_state, date, false, None, attempt, guard).await
            });
            tokio::time::timeout(std::time::Duration::from_secs(15), entered.notified())
                .await
                .expect("model receives request");
            assert_eq!(
                state
                    .store
                    .latest_generation_attempt(&profile.id, date)
                    .unwrap()
                    .unwrap()["completed_groups"],
                0
            );
            if scenario == "timeout" {
                tokio::time::pause();
                tokio::time::advance(std::time::Duration::from_secs(3601)).await;
            }
            if scenario == "cancel" {
                let app = build_router(state.clone());
                let uri = format!(
                    "/api/v2/daily/{date}/generation/{}/cancel",
                    value["id"].as_str().unwrap()
                );
                let cookie = format!("log_inbox_session={}", credentials.session_token);
                let response = json_response(
                    app,
                    "POST",
                    &uri,
                    json!({}),
                    Some(&cookie),
                    Some(&credentials.csrf_token),
                )
                .await;
                assert_eq!(response.status(), StatusCode::OK);
                assert_eq!(response_json(response).await["cancel_requested"], true);
            } else if scenario == "edit" {
                preserved = state
                    .store
                    .create_proposal_revision_if_current(
                        &profile.id,
                        date,
                        None,
                        "structured_edit",
                        &content,
                        &preserved,
                    )
                    .unwrap()
                    .id;
                release.notify_one();
            } else if scenario == "without_references" {
                let body = captured.lock().unwrap().clone().unwrap().to_string();
                assert!(!body.contains("Reference excerpt must not leak"));
                assert!(!body.contains("[[notes/alpha]]"));
                release.notify_one();
            }
            let result = tokio::time::timeout(std::time::Duration::from_secs(3), worker)
                .await
                .unwrap()
                .unwrap();
            if scenario == "without_references" {
                let revision = result.unwrap();
                let snapshot = state
                    .store
                    .proposal_context_snapshot(&revision.id)
                    .unwrap()
                    .unwrap();
                assert_eq!(snapshot.payload["reference_mode"], "none");
                let content: DailyRevisionContent =
                    serde_json::from_value(revision.content).unwrap();
                assert!(
                    content
                        .workstreams
                        .iter()
                        .all(|stream| stream.canonical_links.is_empty())
                );
                assert_eq!(
                    state
                        .store
                        .knowledge_collection(&collection.id)
                        .unwrap()
                        .unwrap(),
                    collection
                );
                assert_eq!(
                    state.store.list_context_mappings(&profile.id).unwrap(),
                    broken_mapping.into_iter().collect::<Vec<_>>()
                );
                assert_eq!(
                    state
                        .store
                        .latest_generation_attempt(&profile.id, date)
                        .unwrap()
                        .unwrap()["completed_groups"],
                    1
                );
                server.abort();
                continue;
            }
            assert!(result.is_err(), "{scenario}");
            let saved = state
                .store
                .latest_generation_attempt(&profile.id, date)
                .unwrap()
                .unwrap();
            assert_eq!(
                saved["state"],
                match scenario {
                    "cancel" => "canceled",
                    "timeout" => "timed_out",
                    _ => "failed",
                }
            );
            assert_eq!(
                state
                    .store
                    .current_proposal_revision(&profile.id, date)
                    .unwrap()
                    .unwrap()
                    .id,
                preserved
            );
            if scenario == "edit" {
                assert!(result.unwrap_err().message.contains("changed"));
            }
            assert!(state.daily_generation_lock.try_lock().is_ok());
            server.abort();
            if scenario == "timeout" {
                tokio::time::resume();
            }
        }
    }

    async fn route_status(app: Router, method: &str, uri: &str, body: &str) -> StatusCode {
        app.oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header(header::HOST, "localhost:8788")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_owned()))
                .expect("request builds"),
        )
        .await
        .expect("router responds")
        .status()
    }

    async fn json_response(
        app: Router,
        method: &str,
        uri: &str,
        body: Value,
        cookie: Option<&str>,
        csrf: Option<&str>,
    ) -> Response {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, "localhost:8788")
            .header(header::ORIGIN, "http://localhost:8788")
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(cookie) = cookie {
            request = request.header(header::COOKIE, cookie);
        }
        if let Some(csrf) = csrf {
            request = request.header("X-CSRF-Token", csrf);
        }
        app.oneshot(
            request
                .body(Body::from(body.to_string()))
                .expect("request builds"),
        )
        .await
        .expect("router responds")
    }

    async fn response_json(response: Response) -> Value {
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .expect("response body reads");
        serde_json::from_slice(&bytes).expect("response is JSON")
    }

    async fn wait_for_generation(app: &Router, cookie: &str, date: &str) {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let response = json_response(
                    app.clone(),
                    "GET",
                    &format!("/api/v2/daily/{date}"),
                    json!({}),
                    Some(cookie),
                    None,
                )
                .await;
                let day = response_json(response).await;
                if day["generation_attempt"]["state"] != "running" {
                    assert_eq!(day["generation_attempt"]["state"], "succeeded", "{day}");
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("generation completes promptly");
    }

    #[tokio::test]
    async fn legacy_routes_are_not_exposed() {
        let refocused = build_router(test_state());
        assert_eq!(
            route_status(refocused.clone(), "GET", "/api/dashboard", "").await,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            route_status(refocused.clone(), "POST", "/mcp", "{}").await,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            route_status(refocused.clone(), "GET", "/api/v2/auth/session", "").await,
            StatusCode::UNAUTHORIZED
        );
        let refocused = build_router(test_state());
        assert_eq!(
            route_status(refocused.clone(), "GET", "/api/v2/migration/cutover", "").await,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            route_status(refocused.clone(), "GET", "/api/vault/connection", "").await,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            route_status(refocused, "GET", "/api/knowledge", "").await,
            StatusCode::NOT_FOUND
        );
    }

    #[tokio::test]
    async fn login_can_issue_a_thirty_day_device_session() {
        let state = test_state();
        state
            .store
            .set_owner_secret_hash(&hash_owner_secret("owner-secret-for-tests").unwrap())
            .unwrap();
        let app = build_router(state);
        let response = json_response(
            app.clone(),
            "POST",
            "/api/v2/auth/login",
            json!({"owner_secret": "owner-secret-for-tests", "remember_me": true}),
            None,
            None,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(
            response
                .headers()
                .get(header::SET_COOKIE)
                .unwrap()
                .to_str()
                .unwrap()
                .contains("Max-Age=2592000")
        );
        let cookie = response
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        let login_body = response_json(response).await;
        assert_eq!(login_body["expires_in_seconds"], 2_592_000);
        let restored = json_response(
            app,
            "GET",
            "/api/v2/auth/session",
            Value::Null,
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(restored.status(), StatusCode::OK);
        let restored_body = response_json(restored).await;
        assert_eq!(restored_body["authenticated"], true);
        assert_ne!(restored_body["csrf_token"], login_body["csrf_token"]);
        assert!(
            restored_body["csrf_token"]
                .as_str()
                .unwrap()
                .starts_with("csrf_")
        );
    }

    #[tokio::test]
    async fn local_setup_persists_sync_choice_and_requires_explicit_opt_in() {
        let state = test_state();
        let credentials = generate_session_credentials();
        state
            .store
            .create_dashboard_session(
                &credentials,
                &[
                    "logs:read".into(),
                    "settings:write".into(),
                    "vault:write".into(),
                ],
                Utc::now(),
                Duration::hours(1),
                Duration::hours(1),
            )
            .unwrap();
        let cookie = format!("log_inbox_session={}", credentials.session_token);
        let app = build_router(state.clone());
        let draft = json!({"timezone":"Europe/Stockholm","daily_root":"Work Log","daily_pattern":"{date}.md","template_path":null,"link_style":"markdown","markdown_sync_enabled":false});
        let preview = response_json(
            json_response(
                app.clone(),
                "POST",
                "/api/v2/settings/workspace/preview",
                draft,
                Some(&cookie),
                Some(&credentials.csrf_token),
            )
            .await,
        )
        .await;
        assert!(
            state.store.active_workspace_profile().unwrap().is_none(),
            "preview never saves"
        );
        let save = json!({"settings":preview["settings"],"preview_digest":preview["preview_digest"],"expected_profile_id":null,"expected_updated_at":null});
        let response = json_response(
            app.clone(),
            "PUT",
            "/api/v2/settings/workspace",
            save.clone(),
            Some(&cookie),
            Some(&credentials.csrf_token),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let first = state.store.active_workspace_profile().unwrap().unwrap();
        assert!(!first.markdown_sync_enabled);
        assert_eq!(
            std::fs::read_dir(state.workspace.canonical_root())
                .unwrap()
                .count(),
            0,
            "local setup creates no Markdown files"
        );
        assert_eq!(
            json_response(
                app.clone(),
                "PUT",
                "/api/v2/settings/workspace",
                save,
                Some(&cookie),
                Some(&credentials.csrf_token)
            )
            .await
            .status(),
            StatusCode::CONFLICT,
            "concurrent initial setup cannot overwrite"
        );
        assert!(
            daily_apply_material(&state, NaiveDate::from_ymd_opt(2026, 12, 15).unwrap()).is_err()
        );
        let omitted = json!({"timezone":"UTC","daily_root":"Work Log","daily_pattern":"{date}.md","template_path":null,"link_style":"markdown"});
        let preview = response_json(
            json_response(
                app.clone(),
                "POST",
                "/api/v2/settings/workspace/preview",
                omitted,
                Some(&cookie),
                Some(&credentials.csrf_token),
            )
            .await,
        )
        .await;
        assert_eq!(
            preview["settings"]["markdown_sync_enabled"], false,
            "legacy omitted flag preserves off"
        );
        let saved = json_response(app.clone(),"PUT","/api/v2/settings/workspace",json!({"settings":preview["settings"],"preview_digest":preview["preview_digest"],"expected_profile_id":first.id,"expected_updated_at":first.updated_at}),Some(&cookie),Some(&credentials.csrf_token)).await;
        assert_eq!(saved.status(), StatusCode::OK);
        let current = state.store.active_workspace_profile().unwrap().unwrap();
        assert!(!current.markdown_sync_enabled);
        let mut opt_in = preview["settings"].clone();
        opt_in["markdown_sync_enabled"] = json!(true);
        let preview = response_json(
            json_response(
                app.clone(),
                "POST",
                "/api/v2/settings/workspace/preview",
                opt_in,
                Some(&cookie),
                Some(&credentials.csrf_token),
            )
            .await,
        )
        .await;
        let saved = json_response(app.clone(),"PUT","/api/v2/settings/workspace",json!({"settings":preview["settings"],"preview_digest":preview["preview_digest"],"expected_profile_id":current.id,"expected_updated_at":current.updated_at}),Some(&cookie),Some(&credentials.csrf_token)).await;
        assert_eq!(saved.status(), StatusCode::OK);
        assert!(
            state
                .store
                .active_workspace_profile()
                .unwrap()
                .unwrap()
                .markdown_sync_enabled
        );
        let mut off = preview["settings"].clone();
        off["markdown_sync_enabled"] = json!(false);
        assert_eq!(
            json_response(
                app,
                "POST",
                "/api/v2/settings/workspace/preview",
                off,
                Some(&cookie),
                Some(&credentials.csrf_token)
            )
            .await
            .status(),
            StatusCode::CONFLICT,
            "existing destination cannot be disabled or strand Apply recovery"
        );
    }

    #[tokio::test]
    async fn workspace_settings_require_csrf_and_preserve_the_active_profile_id() {
        let state = test_state();
        state
            .store
            .set_owner_secret_hash(&hash_owner_secret("owner-secret-for-tests").unwrap())
            .unwrap();
        let app = build_router(state);
        let login = json_response(
            app.clone(),
            "POST",
            "/api/v2/auth/login",
            json!({"owner_secret": "owner-secret-for-tests"}),
            None,
            None,
        )
        .await;
        assert_eq!(login.status(), StatusCode::OK);
        let cookie = login
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        let csrf = response_json(login).await["csrf_token"]
            .as_str()
            .unwrap()
            .to_owned();
        let settings = json!({
            "timezone": "Europe/Stockholm",
            "daily_root": "Work Log",
            "daily_pattern": "{year}/{month_name}/Daily {date}.md",
            "template_path": null,
            "link_style": "markdown"
        });

        let rejected = json_response(
            app.clone(),
            "POST",
            "/api/v2/settings/workspace/preview",
            settings.clone(),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(rejected.status(), StatusCode::FORBIDDEN);

        let preview = json_response(
            app.clone(),
            "POST",
            "/api/v2/settings/workspace/preview",
            settings,
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(preview.status(), StatusCode::OK);
        let preview = response_json(preview).await;
        let saved = json_response(
            app.clone(),
            "PUT",
            "/api/v2/settings/workspace",
            json!({
                "settings": preview["settings"],
                "preview_digest": preview["preview_digest"],
                "expected_profile_id": null,
                "expected_updated_at": null
            }),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(saved.status(), StatusCode::OK);
        let first = response_json(saved).await;
        let profile_id = first["active_profile"]["id"].clone();

        let second_preview = json_response(
            app.clone(),
            "POST",
            "/api/v2/settings/workspace/preview",
            json!({
                "timezone": "UTC",
                "daily_root": "Journal",
                "daily_pattern": "{date}.md",
                "template_path": null,
                "link_style": "wikilink"
            }),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        let second_preview = response_json(second_preview).await;
        let settings_read = json_response(
            app.clone(),
            "GET",
            "/api/v2/settings/workspace",
            json!({}),
            Some(&cookie),
            None,
        )
        .await;
        let settings_read = response_json(settings_read).await;
        let updated = json_response(
            app.clone(),
            "PUT",
            "/api/v2/settings/workspace",
            json!({
                "settings": second_preview["settings"],
                "preview_digest": second_preview["preview_digest"],
                "expected_profile_id": settings_read["active_profile"]["id"],
                "expected_updated_at": settings_read["active_profile"]["updated_at"]
            }),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(updated.status(), StatusCode::OK);
        assert_eq!(
            response_json(updated).await["active_profile"]["id"],
            profile_id
        );
    }

    #[tokio::test]
    async fn knowledge_collections_require_reviewed_scope_and_optimistic_changes() {
        let state = test_state();
        std::fs::create_dir_all(state.workspace.canonical_root().join("Products/Archive")).unwrap();
        std::fs::write(
            state
                .workspace
                .canonical_root()
                .join("Products/Overview.md"),
            "# Product\nprivate body",
        )
        .unwrap();
        std::fs::write(
            state
                .workspace
                .canonical_root()
                .join("Products/Archive/Old.md"),
            "old",
        )
        .unwrap();
        state
            .store
            .set_owner_secret_hash(&hash_owner_secret("owner-secret-for-tests").unwrap())
            .unwrap();
        state
            .store
            .save_active_workspace_profile(
                state.workspace.root_binding(),
                "UTC",
                "Work Log",
                "{date}.md",
                None,
                "markdown",
                None,
            )
            .unwrap();
        let limited = generate_session_credentials();
        state
            .store
            .create_dashboard_session(
                &limited,
                &["knowledge:read".to_owned()],
                Utc::now(),
                Duration::minutes(30),
                Duration::hours(8),
            )
            .unwrap();
        let app = build_router(state);
        assert_eq!(
            route_status(app.clone(), "GET", "/api/v2/knowledge/collections", "").await,
            StatusCode::UNAUTHORIZED
        );
        let login = json_response(
            app.clone(),
            "POST",
            "/api/v2/auth/login",
            json!({"owner_secret": "owner-secret-for-tests"}),
            None,
            None,
        )
        .await;
        let cookie = login.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        let csrf = response_json(login).await["csrf_token"]
            .as_str()
            .unwrap()
            .to_owned();
        let draft = json!({
            "label": " Product context ",
            "purpose": " Product behavior and decisions ",
            "roots": ["Products"],
            "exclusions": ["Products/Archive"],
            "enabled": true
        });

        let limited_cookie = format!("log_inbox_session={}", limited.session_token);
        let limited_preview = json_response(
            app.clone(),
            "POST",
            "/api/v2/knowledge/collections/preview",
            draft.clone(),
            Some(&limited_cookie),
            Some(&limited.csrf_token),
        )
        .await;
        assert_eq!(limited_preview.status(), StatusCode::OK);
        let limited_preview = response_json(limited_preview).await;
        let limited_write = json_response(
            app.clone(),
            "POST",
            "/api/v2/knowledge/collections",
            json!({
                "collection": limited_preview["collection"],
                "preview_digest": limited_preview["preview_digest"],
                "expected_updated_at": null
            }),
            Some(&limited_cookie),
            Some(&limited.csrf_token),
        )
        .await;
        assert_eq!(limited_write.status(), StatusCode::UNAUTHORIZED);

        let missing_csrf = json_response(
            app.clone(),
            "POST",
            "/api/v2/knowledge/collections/preview",
            draft.clone(),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(missing_csrf.status(), StatusCode::FORBIDDEN);
        let preview = json_response(
            app.clone(),
            "POST",
            "/api/v2/knowledge/collections/preview",
            draft,
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(preview.status(), StatusCode::OK);
        let preview = response_json(preview).await;
        assert_eq!(preview["collection"]["label"], "Product context");
        assert_eq!(preview["matched_note_count"], 1);
        assert_eq!(preview["eligible_note_count"], 1);
        assert_eq!(preview["missing_roots"], json!([]));
        assert_eq!(preview["changes_saved"], false);
        assert!(!preview.to_string().contains("private body"));

        let wrong_digest = json_response(
            app.clone(),
            "POST",
            "/api/v2/knowledge/collections",
            json!({
                "collection": preview["collection"],
                "preview_digest": "wrong",
                "expected_updated_at": null
            }),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(wrong_digest.status(), StatusCode::CONFLICT);
        let created = json_response(
            app.clone(),
            "POST",
            "/api/v2/knowledge/collections",
            json!({
                "collection": preview["collection"],
                "preview_digest": preview["preview_digest"],
                "expected_updated_at": null
            }),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(created.status(), StatusCode::CREATED);
        let created = response_json(created).await;
        let id = created["collection"]["id"].as_str().unwrap();
        let created_at = created["collection"]["updated_at"].clone();

        let listed = json_response(
            app.clone(),
            "GET",
            "/api/v2/knowledge/collections",
            json!({}),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(listed.status(), StatusCode::OK);
        assert_eq!(response_json(listed).await["count"], 1);
        let folders = json_response(
            app.clone(),
            "GET",
            "/api/v2/knowledge/folders?query=prod&limit=5",
            json!({}),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(folders.status(), StatusCode::OK);
        assert_eq!(
            response_json(folders).await["folders"],
            json!(["Products", "Products/Archive"])
        );

        let changed_draft = json!({
            "label": "Product context",
            "purpose": "Product behavior and decisions",
            "roots": ["Products"],
            "exclusions": ["Products/Archive"],
            "enabled": false
        });
        let changed_preview = json_response(
            app.clone(),
            "POST",
            "/api/v2/knowledge/collections/preview",
            changed_draft,
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        let changed_preview = response_json(changed_preview).await;
        let stale = json_response(
            app.clone(),
            "PUT",
            &format!("/api/v2/knowledge/collections/{id}"),
            json!({
                "collection": changed_preview["collection"],
                "preview_digest": changed_preview["preview_digest"],
                "expected_updated_at": DateTime::<Utc>::UNIX_EPOCH
            }),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(stale.status(), StatusCode::CONFLICT);
        let updated = json_response(
            app.clone(),
            "PUT",
            &format!("/api/v2/knowledge/collections/{id}"),
            json!({
                "collection": changed_preview["collection"],
                "preview_digest": changed_preview["preview_digest"],
                "expected_updated_at": created_at
            }),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(updated.status(), StatusCode::OK);
        let updated_at = response_json(updated).await["collection"]["updated_at"].clone();

        let stale_delete = json_response(
            app.clone(),
            "DELETE",
            &format!("/api/v2/knowledge/collections/{id}"),
            json!({"expected_updated_at": DateTime::<Utc>::UNIX_EPOCH}),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(stale_delete.status(), StatusCode::CONFLICT);
        let deleted = json_response(
            app.clone(),
            "DELETE",
            &format!("/api/v2/knowledge/collections/{id}"),
            json!({"expected_updated_at": updated_at}),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    }

    #[tokio::test]
    async fn knowledge_review_links_and_ignores_curated_names_without_browsing_files() {
        let mut state = test_state();
        state.llm_config = Some(llm::LlmConfig::for_test("http://127.0.0.1:11434/v1"));
        std::fs::create_dir_all(state.workspace.canonical_root().join("Products")).unwrap();
        std::fs::write(
            state.workspace.canonical_root().join("Products/Alpha.md"),
            "# Alpha\nprivate product details",
        )
        .unwrap();
        state
            .store
            .set_owner_secret_hash(&hash_owner_secret("owner-secret-for-tests").unwrap())
            .unwrap();
        let profile = state
            .store
            .save_active_workspace_profile(
                state.workspace.root_binding(),
                "UTC",
                "Work Log",
                "{date}.md",
                None,
                "markdown",
                None,
            )
            .unwrap();
        state
            .store
            .save_knowledge_collection(
                None,
                &profile.id,
                "Products",
                "Canonical product notes",
                &["Products".to_owned()],
                &[],
                true,
                None,
            )
            .unwrap();
        let event = state
            .store
            .insert_event(log_inbox_core::models::LogEventInput {
                timestamp: Some("2026-09-09T12:00:00Z".parse().unwrap()),
                source: "codex/private-host".to_owned(),
                level: Some("info".to_owned()),
                message: "private event body".to_owned(),
                metadata: Some(serde_json::Map::from_iter([
                    ("product".to_owned(), json!("Unmapped Product")),
                    ("branch".to_owned(), json!("private-branch")),
                ])),
                fingerprint: None,
            })
            .unwrap();
        let limited = generate_session_credentials();
        state
            .store
            .create_dashboard_session(
                &limited,
                &["knowledge:read".to_owned()],
                Utc::now(),
                Duration::minutes(30),
                Duration::hours(8),
            )
            .unwrap();
        let app = build_router(state.clone());
        let limited_cookie = format!("log_inbox_session={}", limited.session_token);
        let limited_review = json_response(
            app.clone(),
            "GET",
            "/api/v2/knowledge/review",
            json!({}),
            Some(&limited_cookie),
            None,
        )
        .await;
        assert_eq!(limited_review.status(), StatusCode::UNAUTHORIZED);
        let limited_context = json_response(
            app.clone(),
            "GET",
            "/api/v2/daily/2026-09-09/context",
            json!({}),
            Some(&limited_cookie),
            None,
        )
        .await;
        assert_eq!(limited_context.status(), StatusCode::UNAUTHORIZED);

        let login = json_response(
            app.clone(),
            "POST",
            "/api/v2/auth/login",
            json!({"owner_secret": "owner-secret-for-tests"}),
            None,
            None,
        )
        .await;
        let cookie = login.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        let csrf = response_json(login).await["csrf_token"]
            .as_str()
            .unwrap()
            .to_owned();
        let notes = json_response(
            app.clone(),
            "GET",
            "/api/v2/knowledge/notes?query=alpha",
            json!({}),
            Some(&cookie),
            None,
        )
        .await;
        let notes = response_json(notes).await;
        assert_eq!(notes["notes"][0]["path"], "Products/Alpha.md");
        assert!(!notes.to_string().contains("private product details"));

        let review = json_response(
            app.clone(),
            "GET",
            "/api/v2/knowledge/review",
            json!({}),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(review.status(), StatusCode::OK);
        let review = response_json(review).await;
        assert_eq!(review["review_status"], "ready");
        assert_eq!(review["unresolved"]["identities"][0]["field"], "product");
        assert_eq!(
            review["unresolved"]["identities"][0]["value"],
            "Unmapped Product"
        );
        let review_text = review.to_string();
        assert!(!review_text.contains("private event body"));
        assert!(!review_text.contains("private-branch"));
        assert!(!review_text.contains("codex/private-host"));

        let outside = json_response(
            app.clone(),
            "POST",
            "/api/v2/knowledge/mappings",
            json!({
                "mapping": {"field": "product", "value": "Unmapped Product", "canonical_note_path": "Elsewhere.md"},
                "expected_updated_at": null
            }),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(outside.status(), StatusCode::CONFLICT);
        let created = json_response(
            app.clone(),
            "POST",
            "/api/v2/knowledge/mappings",
            json!({
                "mapping": {"field": "product", "value": "Unmapped Product", "canonical_note_path": "Products/Alpha.md"},
                "expected_updated_at": null
            }),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(created.status(), StatusCode::CREATED);
        let created = response_json(created).await;
        let mapping_id = created["mapping"]["id"].as_str().unwrap();
        let mapping_updated_at = created["mapping"]["updated_at"].clone();
        let duplicate = json_response(
            app.clone(),
            "POST",
            "/api/v2/knowledge/mappings",
            json!({
                "mapping": {"field": "product", "value": "unmapped product", "canonical_note_path": "Products/Alpha.md"},
                "expected_updated_at": null
            }),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(duplicate.status(), StatusCode::CONFLICT);
        let linked_review = json_response(
            app.clone(),
            "GET",
            "/api/v2/knowledge/review",
            json!({}),
            Some(&cookie),
            None,
        )
        .await;
        let linked_review = response_json(linked_review).await;
        assert_eq!(linked_review["mappings"].as_array().unwrap().len(), 1);
        assert!(
            linked_review["unresolved"]["identities"]
                .as_array()
                .unwrap()
                .is_empty()
        );

        let date = NaiveDate::from_ymd_opt(2026, 9, 9).unwrap();
        state
            .store
            .ensure_daily_day(date, "Work Log/2026-09-09.md", None)
            .unwrap();
        let evidence_snapshot = state
            .store
            .create_evidence_snapshot(&profile.id, date, std::slice::from_ref(&event.id))
            .unwrap();
        let collections = state.store.list_knowledge_collections(&profile.id).unwrap();
        let mappings = state.store.list_context_mappings(&profile.id).unwrap();
        let resolution = knowledge::resolve_knowledge_with_excerpts(
            &state.workspace,
            &collections,
            &mappings,
            std::slice::from_ref(&event),
            true,
        )
        .unwrap()
        .unwrap();
        let context_snapshot = state
            .store
            .create_context_snapshot(&profile.id, date, &resolution.snapshot_payload)
            .unwrap();
        let workstream_id = resolution.snapshot_payload["resolved_groups"][0]["canonical_group_id"]
            .as_str()
            .unwrap();
        state
            .store
            .create_proposal_revision_with_context(
                &profile.id,
                date,
                Some(&evidence_snapshot.id),
                &context_snapshot.id,
                "generated",
                &json!({
                    "schema_version": 1,
                    "workstreams": [{
                        "id": workstream_id,
                        "title": "Alpha work",
                        "evidence_event_ids": [event.id],
                        "canonical_links": ["[[Products/Alpha]]"],
                        "outcome": [{"text": "Completed Alpha work.", "evidence_event_ids": [event.id]}],
                        "decision": [], "trade_off": [], "validation": [], "blocker": [], "follow_up": []
                    }],
                    "manual_entry_ids": [],
                    "open_questions": []
                }),
            )
            .unwrap();
        state
            .store
            .decide_snapshot_evidence(
                &evidence_snapshot.id,
                &event.id,
                "include",
                None,
                "owner",
                None,
            )
            .unwrap();
        let context = json_response(
            app.clone(),
            "GET",
            "/api/v2/daily/2026-09-09/context",
            json!({}),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(context.status(), StatusCode::OK);
        let context = response_json(context).await;
        assert_eq!(context["status"], "current");
        assert_eq!(
            context["workstreams"][0]["notes"][0]["path"],
            "Products/Alpha.md"
        );
        assert_eq!(context["workstreams"][0]["notes"][0]["attached"], true);
        let context_text = context.to_string();
        assert!(context_text.contains("private product details"));
        assert!(!context_text.contains("private event body"));

        std::fs::write(
            state.workspace.canonical_root().join("Products/Alpha.md"),
            "# Alpha renamed\nprivate product details",
        )
        .unwrap();
        let changed_context = json_response(
            app.clone(),
            "GET",
            "/api/v2/daily/2026-09-09/context",
            json!({}),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(response_json(changed_context).await["status"], "changed");
        std::fs::remove_file(state.workspace.canonical_root().join("Products/Alpha.md")).unwrap();
        let invalid_context = json_response(
            app.clone(),
            "GET",
            "/api/v2/daily/2026-09-09/context",
            json!({}),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(response_json(invalid_context).await["status"], "invalid");
        let stale_apply = json_response(
            app.clone(),
            "GET",
            "/api/v2/daily/2026-09-09/apply-preview",
            json!({}),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(stale_apply.status(), StatusCode::CONFLICT);
        assert!(
            response_json(stale_apply).await["error"]
                .as_str()
                .unwrap()
                .contains("removed or excluded")
        );

        let stale = json_response(
            app.clone(),
            "PUT",
            &format!("/api/v2/knowledge/mappings/{mapping_id}"),
            json!({
                "mapping": {"field": "product", "value": "Unmapped Product", "canonical_note_path": "Products/Alpha.md", "enabled": false},
                "expected_updated_at": DateTime::<Utc>::UNIX_EPOCH
            }),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(stale.status(), StatusCode::CONFLICT);
        let deleted = json_response(
            app.clone(),
            "DELETE",
            &format!("/api/v2/knowledge/mappings/{mapping_id}"),
            json!({"expected_updated_at": mapping_updated_at}),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(deleted.status(), StatusCode::NO_CONTENT);

        let ignored = json_response(
            app.clone(),
            "POST",
            "/api/v2/knowledge/ignored",
            json!({"field": "product", "value": "Unmapped Product"}),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(ignored.status(), StatusCode::CREATED);
        let ignored = response_json(ignored).await;
        let ignored_id = ignored["ignored"]["id"].as_str().unwrap();
        let ignored_review = json_response(
            app.clone(),
            "GET",
            "/api/v2/knowledge/review",
            json!({}),
            Some(&cookie),
            None,
        )
        .await;
        let ignored_review = response_json(ignored_review).await;
        assert_eq!(ignored_review["ignored"].as_array().unwrap().len(), 1);
        assert!(
            ignored_review["unresolved"]["identities"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        let reopened = json_response(
            app.clone(),
            "DELETE",
            &format!("/api/v2/knowledge/ignored/{ignored_id}"),
            json!({}),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(reopened.status(), StatusCode::NO_CONTENT);
    }

    #[tokio::test]
    async fn automation_settings_are_explicit_and_optimistically_saved() {
        let state = test_state();
        state
            .store
            .set_owner_secret_hash(&hash_owner_secret("owner-secret-for-tests").unwrap())
            .unwrap();
        let profile = state
            .store
            .save_active_workspace_profile(
                state.workspace.root_binding(),
                "Europe/Stockholm",
                "Work Log",
                "{date}.md",
                None,
                "markdown",
                None,
            )
            .unwrap();
        let app = build_router(state);
        let login = json_response(
            app.clone(),
            "POST",
            "/api/v2/auth/login",
            json!({"owner_secret": "owner-secret-for-tests"}),
            None,
            None,
        )
        .await;
        let cookie = login.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        let csrf = response_json(login).await["csrf_token"]
            .as_str()
            .unwrap()
            .to_owned();

        let defaults = json_response(
            app.clone(),
            "GET",
            "/api/v2/settings/automation",
            json!({}),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(defaults.status(), StatusCode::OK);
        let defaults = response_json(defaults).await;
        assert_eq!(defaults["saved"], false);
        assert_eq!(defaults["settings"]["enabled"], false);
        assert_eq!(defaults["settings"]["generation_time"], "00:15");
        assert_eq!(defaults["writes_markdown_automatically"], false);

        let save = json_response(
            app.clone(),
            "PUT",
            "/api/v2/settings/automation",
            json!({
                "enabled": true,
                "generation_time": "01:30",
                "catch_up_days": 14,
                "raw_retention_days": 30,
                "audit_retention_days": 45,
                "recovery_retention_days": 60,
                "expected_updated_at": null
            }),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(save.status(), StatusCode::OK);
        let saved = response_json(save).await;
        assert_eq!(saved["settings"]["workspace_id"], profile.id);
        assert_eq!(saved["settings"]["generation_time"], "01:30");
        assert_eq!(saved["writes_markdown_automatically"], false);

        let stale = json_response(
            app,
            "PUT",
            "/api/v2/settings/automation",
            json!({
                "enabled": false,
                "generation_time": "00:15",
                "catch_up_days": 7,
                "raw_retention_days": 30,
                "audit_retention_days": 30,
                "recovery_retention_days": 30,
                "expected_updated_at": null
            }),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(stale.status(), StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn space_tree_grows_on_ingest_and_merge_is_undoable() {
        let (state, _profile, _date) = generation_test_state();
        let now = Utc::now();
        for (offset, product, feature) in [
            (20, "Sweet Forms", Some("Builder")),
            (10, "SweetForms", None),
        ] {
            let mut meta = json!({"product": product, "repo": "SweetOne", "session_id": "s1"});
            if let Some(feature) = feature {
                meta["feature"] = json!(feature);
            }
            state
                .store
                .insert_event(log_inbox_core::models::LogEventInput {
                    source: "codex/test".into(),
                    level: None,
                    timestamp: Some(now - Duration::minutes(offset)),
                    message: "Added validation messages. More text".into(),
                    metadata: Some(serde_json::from_value(meta).unwrap()),
                    fingerprint: None,
                })
                .unwrap();
        }
        let credentials = generate_session_credentials();
        state
            .store
            .create_dashboard_session(
                &credentials,
                &["logs:read".into(), "settings:write".into()],
                Utc::now(),
                Duration::hours(1),
                Duration::hours(1),
            )
            .unwrap();
        let cookie = format!("log_inbox_session={}", credentials.session_token);
        let csrf = credentials.csrf_token.clone();
        let app = build_router(state.clone());

        let anonymous =
            json_response(app.clone(), "GET", "/api/v2/space", json!({}), None, None).await;
        assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);

        let tree = json_response(
            app.clone(),
            "GET",
            "/api/v2/space",
            json!({}),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(tree.status(), StatusCode::OK);
        let tree = response_json(tree).await;
        let nodes = tree["nodes"].as_array().unwrap();
        let find = |name: &str| nodes.iter().find(|n| n["name"] == name).unwrap().clone();
        let forms = find("Sweet Forms");
        let variant = find("SweetForms");
        assert_eq!(find("Builder")["parent_id"], forms["id"]);
        assert_eq!(forms["kind"], "product");
        assert_eq!(forms["is_new"], true);
        assert!(forms["last_activity"].is_string());
        assert_eq!(tree["variant_hints"][0]["variant_id"], variant["id"]);
        assert_eq!(tree["variant_hints"][0]["target_id"], forms["id"]);
        assert!(forms["minutes_this_week"].as_i64().unwrap() >= 0);

        let detail = json_response(
            app.clone(),
            "GET",
            &format!("/api/v2/space/{}", forms["id"]),
            json!({}),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(detail.status(), StatusCode::OK);
        let detail = response_json(detail).await;
        assert_eq!(detail["summary"][0], "Added validation messages.");
        assert_eq!(detail["repos"][0], "SweetOne");
        assert_eq!(detail["children"][0]["name"], "Builder");
        let missing = json_response(
            app.clone(),
            "GET",
            "/api/v2/space/9999",
            json!({}),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);

        // Writes need the CSRF token.
        let body = json!({"action":"merge","node_id":variant["id"],"target_id":forms["id"]});
        let no_csrf = json_response(
            app.clone(),
            "POST",
            "/api/v2/space/tidy",
            body.clone(),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(no_csrf.status(), StatusCode::FORBIDDEN);
        let merged = json_response(
            app.clone(),
            "POST",
            "/api/v2/space/tidy",
            body,
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(merged.status(), StatusCode::OK);
        let tidy_id = response_json(merged).await["tidy_id"].clone();
        let after = response_json(
            json_response(
                app.clone(),
                "GET",
                "/api/v2/space",
                json!({}),
                Some(&cookie),
                None,
            )
            .await,
        )
        .await;
        assert!(
            after["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .all(|n| n["name"] != "SweetForms")
        );
        assert!(after["variant_hints"].as_array().unwrap().is_empty());
        let log = response_json(
            json_response(
                app.clone(),
                "GET",
                "/api/v2/space/tidy?limit=10",
                json!({}),
                Some(&cookie),
                None,
            )
            .await,
        )
        .await;
        assert_eq!(
            log["tidy"][0]["text"],
            "Merged \"SweetForms\" into Sweet Forms"
        );

        let undo_path = format!("/api/v2/space/tidy/{tidy_id}/undo");
        let undo = json_response(
            app.clone(),
            "POST",
            &undo_path,
            json!({}),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(undo.status(), StatusCode::OK);
        let again = json_response(
            app.clone(),
            "POST",
            &undo_path,
            json!({}),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(again.status(), StatusCode::BAD_REQUEST);
        let restored = response_json(
            json_response(
                app.clone(),
                "GET",
                "/api/v2/space",
                json!({}),
                Some(&cookie),
                None,
            )
            .await,
        )
        .await;
        assert!(
            restored["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|n| n["name"] == "SweetForms")
        );

        // Ingest never fails for a bad tidy, and the agent setup text lists the tree.
        let bad = json_response(
            app.clone(),
            "POST",
            "/api/v2/space/tidy",
            json!({"action":"rename","node_id":forms["id"],"name":"  "}),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
        let page = super::space_page().await;
        assert_eq!(page.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn space_pages_can_be_written_moved_folded_and_restored() {
        let (state, _profile, _date) = generation_test_state();
        let now = Utc::now();
        for (offset, feature, repo) in [
            (30, "Login", "R1"),
            (20, "Login", "R1"),
            (10, "Authentication", "R2"),
        ] {
            state
                .store
                .insert_event(log_inbox_core::models::LogEventInput {
                    source: "codex/test".into(),
                    level: None,
                    timestamp: Some(now - Duration::minutes(offset)),
                    message: "Fixed the thing. More".into(),
                    metadata: Some(
                        serde_json::from_value(json!({
                            "product": "Forms", "feature": feature, "repo": repo, "session_id": "s"
                        }))
                        .unwrap(),
                    ),
                    fingerprint: None,
                })
                .unwrap();
        }
        let credentials = generate_session_credentials();
        state
            .store
            .create_dashboard_session(
                &credentials,
                &["logs:read".into(), "settings:write".into()],
                Utc::now(),
                Duration::hours(1),
                Duration::hours(1),
            )
            .unwrap();
        let cookie = format!("log_inbox_session={}", credentials.session_token);
        let csrf = credentials.csrf_token.clone();
        let app = build_router(state.clone());
        let get = |path: String| {
            let app = app.clone();
            let cookie = cookie.clone();
            async move {
                let r = json_response(app, "GET", &path, json!({}), Some(&cookie), None).await;
                (r.status(), response_json(r).await)
            }
        };
        let send = |method: &'static str, path: String, body: Value, token: Option<String>| {
            let app = app.clone();
            let cookie = cookie.clone();
            async move {
                let r =
                    json_response(app, method, &path, body, Some(&cookie), token.as_deref()).await;
                (r.status(), response_json(r).await)
            }
        };
        let tree = get("/api/v2/space".into()).await.1;
        let nodes = tree["nodes"].as_array().unwrap();
        let find = |name: &str| nodes.iter().find(|n| n["name"] == name).unwrap().clone();
        let (forms, login, auth) = (find("Forms"), find("Login"), find("Authentication"));
        assert_eq!(login["origin"], "agent");
        assert_eq!(login["has_body"], false);
        assert_eq!(login["old"], false);
        assert!(tree["fresh"].as_array().unwrap().contains(&forms["id"]));

        // Writing needs CSRF; the first real save turns an agent page into a written one.
        let id = login["id"].as_i64().unwrap();
        let detail = get(format!("/api/v2/space/{id}")).await.1;
        assert_eq!(detail["recent"][0]["repo"], "R1");
        assert_eq!(detail["recent"][0]["outcome"], "Fixed the thing. More.");
        assert_eq!(detail["has_history"], false);
        let stamp = detail["node"]["updated_at"].as_str().unwrap().to_owned();
        let body_path = format!("/api/v2/space/{id}/body");
        let nocsrf = send(
            "PUT",
            body_path.clone(),
            json!({"body_md": "Hi", "base_updated_at": stamp}),
            None,
        )
        .await;
        assert_eq!(nocsrf.0, StatusCode::FORBIDDEN);
        let saved = send(
            "PUT",
            body_path.clone(),
            json!({"body_md": "See [[Authentication]]", "base_updated_at": stamp}),
            Some(csrf.clone()),
        )
        .await;
        assert_eq!(saved.0, StatusCode::OK);
        assert_eq!(saved.1["converted"], true);
        let stale = send(
            "PUT",
            body_path.clone(),
            json!({"body_md": "Other", "base_updated_at": stamp}),
            Some(csrf.clone()),
        )
        .await;
        assert_eq!(stale.0, StatusCode::CONFLICT);
        let stamp = saved.1["updated_at"].as_str().unwrap().to_owned();
        let big = send(
            "PUT",
            body_path.clone(),
            json!({"body_md": "x".repeat(200 * 1024 + 1), "base_updated_at": stamp}),
            Some(csrf.clone()),
        )
        .await;
        assert_eq!(big.0, StatusCode::BAD_REQUEST);
        let again = send(
            "PUT",
            body_path.clone(),
            json!({"body_md": "Rewritten", "base_updated_at": stamp}),
            Some(csrf.clone()),
        )
        .await;
        assert_eq!(again.1["converted"], false);

        // History and restore.
        let history = get(format!("/api/v2/space/{id}/history?limit=3")).await.1;
        assert_eq!(history["history"].as_array().unwrap().len(), 1);
        assert_eq!(history["history"][0]["preview"], "See [[Authentication]]");
        let rev = history["history"][0]["id"].as_i64().unwrap();
        let restored = send(
            "POST",
            format!("/api/v2/space/{id}/history/{rev}/restore"),
            json!({}),
            Some(csrf.clone()),
        )
        .await;
        assert_eq!(restored.0, StatusCode::OK);
        assert_eq!(restored.1["body_md"], "See [[Authentication]]");
        let missing = send(
            "POST",
            format!("/api/v2/space/{id}/history/99999/restore"),
            json!({}),
            Some(csrf.clone()),
        )
        .await;
        assert_eq!(missing.0, StatusCode::BAD_REQUEST);

        // Linked from, and the tree now shows the written page.
        let detail = get(format!("/api/v2/space/{}", auth["id"])).await.1;
        assert_eq!(detail["linked_from"], json!([{"id": id, "name": "Login"}]));
        let tree = get("/api/v2/space".into()).await.1;
        let row = tree["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["id"] == login["id"])
            .unwrap()
            .clone();
        assert_eq!(
            (row["origin"].as_str(), row["has_body"].as_bool()),
            (Some("written"), Some(true))
        );

        // New pages: unique names per parent.
        let one = send(
            "POST",
            "/api/v2/space/nodes".into(),
            json!({"parent_id": forms["id"], "name": ""}),
            Some(csrf.clone()),
        )
        .await;
        assert_eq!(one.0, StatusCode::OK);
        assert_eq!(one.1["name"], "Untitled");
        let two = send(
            "POST",
            "/api/v2/space/nodes".into(),
            json!({"parent_id": forms["id"]}),
            Some(csrf.clone()),
        )
        .await;
        assert_eq!(two.1["name"], "Untitled 2");
        let nocsrf = send(
            "POST",
            "/api/v2/space/nodes".into(),
            json!({"parent_id": null}),
            None,
        )
        .await;
        assert_eq!(nocsrf.0, StatusCode::FORBIDDEN);

        // Move under a deep page; cycles are refused; fold goes back up.
        let inner = one.1["id"].clone();
        let cycle = send(
            "POST",
            "/api/v2/space/tidy".into(),
            json!({"action": "move", "node_id": forms["id"], "parent_id": inner}),
            Some(csrf.clone()),
        )
        .await;
        assert_eq!(cycle.0, StatusCode::CONFLICT);
        let moved = send(
            "POST",
            "/api/v2/space/tidy".into(),
            json!({"action": "move", "node_id": auth["id"], "parent_id": inner}),
            Some(csrf.clone()),
        )
        .await;
        assert_eq!(moved.0, StatusCode::OK);
        let tree = get("/api/v2/space".into()).await.1;
        let row = tree["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["id"] == auth["id"])
            .unwrap()
            .clone();
        assert_eq!(
            (row["parent_id"].clone(), row["origin"].as_str()),
            (inner.clone(), Some("written"))
        );
        let undone = send(
            "POST",
            format!("/api/v2/space/tidy/{}/undo", moved.1["tidy_id"]),
            json!({}),
            Some(csrf.clone()),
        )
        .await;
        assert_eq!(undone.0, StatusCode::OK);
        let folded = send(
            "POST",
            "/api/v2/space/tidy".into(),
            json!({"action": "fold", "node_id": inner}),
            Some(csrf.clone()),
        )
        .await;
        assert_eq!(folded.0, StatusCode::OK);
        let top = send(
            "POST",
            "/api/v2/space/nodes".into(),
            json!({"parent_id": null, "name": "Notes"}),
            Some(csrf.clone()),
        )
        .await;
        let nothing = send(
            "POST",
            "/api/v2/space/tidy".into(),
            json!({"action": "fold", "node_id": top.1["id"]}),
            Some(csrf.clone()),
        )
        .await;
        assert_eq!(nothing.0, StatusCode::CONFLICT);

        // Remove hides a page; it is listed as removed and restores via undo.
        let removed = send(
            "POST",
            "/api/v2/space/tidy".into(),
            json!({"action": "remove", "node_id": top.1["id"], "ignore": true}),
            Some(csrf.clone()),
        )
        .await;
        assert_eq!(removed.0, StatusCode::OK);
        let tree = get("/api/v2/space".into()).await.1;
        assert!(
            !tree["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|n| n["id"] == top.1["id"])
        );
        let list = get("/api/v2/space/removed".into()).await.1;
        assert_eq!(list["removed"][0]["node_id"], top.1["id"]);
        assert_eq!(list["removed"][0]["ignored"], true);
        let back = send(
            "POST",
            format!("/api/v2/space/tidy/{}/undo", list["removed"][0]["tidy_id"]),
            json!({}),
            Some(csrf.clone()),
        )
        .await;
        assert_eq!(back.0, StatusCode::OK);
        let list = get("/api/v2/space/removed".into()).await.1;
        assert_eq!(list["removed"], json!([]));

        // Suggestions: the agent page twin of a curated page, until dismissed.
        let curated = send(
            "POST",
            "/api/v2/space/nodes".into(),
            json!({"parent_id": null, "name": "Authentication"}),
            Some(csrf.clone()),
        )
        .await;
        let sugg = get("/api/v2/space/suggestions".into()).await.1;
        assert_eq!(
            sugg["suggestions"],
            json!([{
                "kind": "merge", "src_id": auth["id"], "src_name": "Authentication",
                "dst_id": curated.1["id"], "dst_name": "Authentication",
            }])
        );
        let dismissed = send(
            "POST",
            "/api/v2/space/hints/dismiss".into(),
            json!({"variant_id": auth["id"], "target_id": curated.1["id"]}),
            Some(csrf.clone()),
        )
        .await;
        assert_eq!(dismissed.0, StatusCode::OK);
        let sugg = get("/api/v2/space/suggestions".into()).await.1;
        assert!(sugg["suggestions"].as_array().unwrap().is_empty());
        let anon = json_response(
            app.clone(),
            "GET",
            "/api/v2/space/suggestions",
            json!({}),
            None,
            None,
        )
        .await;
        assert_eq!(anon.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn space_import_needs_auth_csrf_and_a_notes_folder() {
        let (state, profile, _date) = generation_test_state();
        let credentials = generate_session_credentials();
        state
            .store
            .create_dashboard_session(
                &credentials,
                &["logs:read".into(), "settings:write".into()],
                Utc::now(),
                Duration::hours(1),
                Duration::hours(1),
            )
            .unwrap();
        let cookie = format!("log_inbox_session={}", credentials.session_token);
        let csrf = credentials.csrf_token.clone();
        let app = build_router(state.clone());
        let path = "/api/v2/space/import";

        let anonymous = json_response(app.clone(), "POST", path, json!({}), None, None).await;
        assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
        let no_csrf =
            json_response(app.clone(), "POST", path, json!({}), Some(&cookie), None).await;
        assert_eq!(no_csrf.status(), StatusCode::FORBIDDEN);
        let none = json_response(
            app.clone(),
            "POST",
            path,
            json!({}),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(none.status(), StatusCode::CONFLICT);
        let none = response_json(none).await;
        assert_eq!(none["code"], "vault_not_connected");
        let tree = response_json(
            json_response(
                app.clone(),
                "GET",
                "/api/v2/space",
                json!({}),
                Some(&cookie),
                None,
            )
            .await,
        )
        .await;
        assert_eq!(tree["import"]["vault_connected"], false);

        // With a mounted vault the import runs and Space shows the notes.
        let vault =
            std::env::temp_dir().join(format!("log-inbox-api-vault-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(vault.join("03 Products/Alpha")).unwrap();
        std::fs::write(
            vault.join("03 Products/Alpha/Alpha.md"),
            "# Alpha\n[[Beta]]",
        )
        .unwrap();
        std::fs::write(vault.join("03 Products/Alpha/Beta.md"), "Beta").unwrap();
        let mut mounted = state.clone();
        mounted.workspace = InspectedWorkspace::inspect(&vault).unwrap();
        mounted
            .store
            .save_active_workspace_profile(
                mounted.workspace.root_binding(),
                "UTC",
                "Work Log",
                "{date}.md",
                None,
                "markdown",
                Some((&profile.id, profile.updated_at)),
            )
            .unwrap();
        let app = build_router(mounted);
        let tree = response_json(
            json_response(
                app.clone(),
                "GET",
                "/api/v2/space",
                json!({}),
                Some(&cookie),
                None,
            )
            .await,
        )
        .await;
        assert_eq!(tree["import"]["vault_connected"], true);
        assert_eq!(tree["import"]["has_run"], false);
        let done = json_response(
            app.clone(),
            "POST",
            path,
            json!({}),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(done.status(), StatusCode::OK);
        assert_eq!(response_json(done).await["notes"], 2);
        let tree = response_json(
            json_response(
                app.clone(),
                "GET",
                "/api/v2/space",
                json!({}),
                Some(&cookie),
                None,
            )
            .await,
        )
        .await;
        assert_eq!(tree["import"]["has_run"], true);
        let alpha = tree["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["name"] == "alpha")
            .unwrap()
            .clone();
        let detail = response_json(
            json_response(
                app,
                "GET",
                &format!("/api/v2/space/{}", alpha["id"]),
                json!({}),
                Some(&cookie),
                None,
            )
            .await,
        )
        .await;
        assert_eq!(detail["node"]["body_md"], "# Alpha\n[[Beta]]");
        assert_eq!(
            detail["node"]["source_note_path"],
            "03 Products/Alpha/Alpha.md"
        );
        let _ = std::fs::remove_dir_all(vault);
    }

    #[tokio::test]
    async fn agent_guidance_reports_coverage_and_evidence_corrections_preserve_ingest() {
        let (state, profile, date) = generation_test_state();
        let first = state
            .store
            .insert_event(log_inbox_core::models::LogEventInput {
                source: "codex/test".into(),
                level: None,
                timestamp: Some("2026-09-09T11:00:00Z".parse().unwrap()),
                message: "Started task".into(),
                metadata: Some(
                    serde_json::from_value(json!({"task_id":"task-42","event_type":"start"}))
                        .unwrap(),
                ),
                fingerprint: None,
            })
            .unwrap();
        let second = state
            .store
            .insert_event(log_inbox_core::models::LogEventInput {
                source: "codex/test".into(),
                level: None,
                timestamp: Some("2026-09-09T12:00:00Z".parse().unwrap()),
                message: "Finished task".into(),
                metadata: Some(
                    serde_json::from_value(json!({"task_id":"task-42","event_type":"complete"}))
                        .unwrap(),
                ),
                fingerprint: None,
            })
            .unwrap();
        let credentials = generate_session_credentials();
        state
            .store
            .create_dashboard_session(
                &credentials,
                &[
                    "logs:read".into(),
                    "settings:write".into(),
                    "review:write".into(),
                ],
                Utc::now(),
                Duration::hours(1),
                Duration::hours(1),
            )
            .unwrap();
        let cookie = format!("log_inbox_session={}", credentials.session_token);
        let app = build_router(state.clone());
        let guidance = json_response(
            app.clone(),
            "GET",
            "/api/v2/settings/agent-guidance",
            json!({}),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(guidance.status(), StatusCode::OK);
        let guidance = response_json(guidance).await;
        assert!(
            guidance["coverage"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["field"] == "task_id")
        );
        assert!(guidance["snippet"].as_str().unwrap().contains("task_id"));

        let unauthenticated = json_response(
            app.clone(),
            "GET",
            "/api/v2/settings/agent-connections",
            json!({}),
            None,
            None,
        )
        .await;
        assert_eq!(unauthenticated.status(), StatusCode::UNAUTHORIZED);
        let connections = json_response(
            app.clone(),
            "GET",
            "/api/v2/settings/agent-connections",
            json!({}),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(connections.status(), StatusCode::OK);
        let connections = response_json(connections).await;
        let report_path = "/api/v2/time-report?from=2026-11-01&to=2026-11-30&weekdays_only=true&exclude_projects=log-inbox";
        let locked = json_response(app.clone(), "GET", report_path, json!({}), None, None).await;
        assert_eq!(locked.status(), StatusCode::UNAUTHORIZED);
        let report = json_response(
            app.clone(),
            "GET",
            report_path,
            json!({}),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(report.status(), StatusCode::OK);
        let report = response_json(report).await;
        assert_eq!(report["filters"]["exclude_projects"], json!(["log-inbox"]));
        assert_eq!(report["idle_gap_minutes"], 30);
        let too_long = json_response(
            app.clone(),
            "GET",
            "/api/v2/time-report?from=2026-10-01&to=2026-11-30",
            json!({}),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(too_long.status(), StatusCode::BAD_REQUEST);
        let unsafe_override = json_response(
            app.clone(),
            "PUT",
            "/api/v2/time-report/override",
            json!({"date": "2026-11-04", "key": "app\u{1f}", "minutes": 90}),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(unsafe_override.status(), StatusCode::FORBIDDEN);

        // Quick add: needs CSRF, rejects unclear lines, counts in the report, undoes.
        let line =
            json!({"line": "[Sweet Quick › Onboarding › Calls] customer call 1h30 yesterday"});
        let no_csrf = json_response(
            app.clone(),
            "POST",
            "/api/v2/manual-entries",
            line.clone(),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(no_csrf.status(), StatusCode::FORBIDDEN);
        let unclear = json_response(
            app.clone(),
            "POST",
            "/api/v2/manual-entries",
            json!({"line": "sprint 5"}),
            Some(&cookie),
            Some(&credentials.csrf_token),
        )
        .await;
        assert_eq!(unclear.status(), StatusCode::BAD_REQUEST);
        let two = json_response(
            app.clone(),
            "POST",
            "/api/v2/manual-entries",
            json!({"line": "call 45m then 1h"}),
            Some(&cookie),
            Some(&credentials.csrf_token),
        )
        .await;
        assert_eq!(two.status(), StatusCode::BAD_REQUEST);
        let added = json_response(
            app.clone(),
            "POST",
            "/api/v2/manual-entries",
            line,
            Some(&cookie),
            Some(&credentials.csrf_token),
        )
        .await;
        assert_eq!(added.status(), StatusCode::OK);
        let added = response_json(added).await;
        let event_id = added["event_id"].as_str().unwrap().to_owned();
        assert_eq!(added["entry"]["minutes"], 90);
        let entry_date = added["entry"]["date"].as_str().unwrap().to_owned();
        let stored = state
            .store
            .get_events_by_ids(std::slice::from_ref(&event_id))
            .unwrap();
        assert_eq!(stored[0].source, "owner/manual");
        assert_eq!(stored[0].metadata["product"], "Sweet Quick");
        assert_eq!(stored[0].metadata["feature"], "Calls");
        assert_eq!(stored[0].metadata["manual_minutes"], 90);
        let day_path = format!("/api/v2/time-report?from={entry_date}&to={entry_date}");
        let day = json_response(
            app.clone(),
            "GET",
            &day_path,
            json!({}),
            Some(&cookie),
            None,
        )
        .await;
        let day = response_json(day).await;
        let rows = day["days"][0]["rows"].as_array().unwrap();
        let manual = rows.iter().find(|row| row["manual"] == true).unwrap();
        assert_eq!(manual["observed_minutes"], 90);
        assert_eq!(manual["project"], "Sweet Quick");
        let csv_path = format!("{day_path}&format=csv");
        let csv = json_response(
            app.clone(),
            "GET",
            &csv_path,
            json!({}),
            Some(&cookie),
            None,
        )
        .await;
        let csv = String::from_utf8(
            axum::body::to_bytes(csv.into_body(), usize::MAX)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(
            csv.contains("Sweet Quick") && csv.contains(",1.50,manual,"),
            "{csv}"
        );
        let undo_path = format!("/api/v2/manual-entries/{event_id}");
        let denied = json_response(
            app.clone(),
            "DELETE",
            &undo_path,
            json!({}),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
        let undone = json_response(
            app.clone(),
            "DELETE",
            &undo_path,
            json!({}),
            Some(&cookie),
            Some(&credentials.csrf_token),
        )
        .await;
        assert_eq!(undone.status(), StatusCode::OK);
        let again = json_response(
            app.clone(),
            "DELETE",
            &undo_path,
            json!({}),
            Some(&cookie),
            Some(&credentials.csrf_token),
        )
        .await;
        assert_eq!(again.status(), StatusCode::NOT_FOUND);
        let day = json_response(
            app.clone(),
            "GET",
            &day_path,
            json!({}),
            Some(&cookie),
            None,
        )
        .await;
        let day = response_json(day).await;
        assert!(!day.to_string().contains("manual\":true"));
        // A note without a duration: stored, listed for the day, counts no hours.
        let note = json_response(
            app.clone(),
            "POST",
            "/api/v2/manual-entries",
            json!({"line": "[Sweet Quick] pricing idea for sprint 5", "date": "2026-11-04", "note": true}),
            Some(&cookie),
            Some(&credentials.csrf_token),
        )
        .await;
        assert_eq!(note.status(), StatusCode::OK);
        let note = response_json(note).await;
        assert!(note["entry"]["minutes"].is_null());
        let note_id = note["event_id"].as_str().unwrap().to_owned();
        let stored = state
            .store
            .get_events_by_ids(std::slice::from_ref(&note_id))
            .unwrap();
        assert!(stored[0].metadata.get("manual_minutes").is_none());
        assert_eq!(stored[0].metadata["manual_date"], "2026-11-04");
        let report = json_response(
            app.clone(),
            "GET",
            "/api/v2/time-report?from=2026-11-04&to=2026-11-04",
            json!({}),
            Some(&cookie),
            None,
        )
        .await;
        assert!(
            !response_json(report)
                .await
                .to_string()
                .contains("pricing idea")
        );
        let daily = json_response(
            app.clone(),
            "GET",
            "/api/v2/daily/2026-11-04",
            json!({}),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(daily.status(), StatusCode::OK);
        let daily = response_json(daily).await;
        assert_eq!(daily["owner_notes"][0]["id"], note_id.as_str());
        assert!(daily["owner_notes"][0]["minutes"].is_null());
        assert_eq!(
            daily["owner_notes"][0]["space_path"][0]["name"],
            "Sweet Quick"
        );
        assert!(
            !daily["automated_evidence"]["events"]
                .to_string()
                .contains("owner/manual")
        );
        let gone = json_response(
            app.clone(),
            "DELETE",
            &format!("/api/v2/manual-entries/{note_id}"),
            json!({}),
            Some(&cookie),
            Some(&credentials.csrf_token),
        )
        .await;
        assert_eq!(gone.status(), StatusCode::OK);
        let agent_event = json_response(
            app.clone(),
            "DELETE",
            &format!("/api/v2/manual-entries/{}", first.id),
            json!({}),
            Some(&cookie),
            Some(&credentials.csrf_token),
        )
        .await;
        assert_eq!(agent_event.status(), StatusCode::BAD_REQUEST);
        let agents = connections["agents"].as_array().unwrap();
        assert_eq!(
            agents
                .iter()
                .map(|agent| agent["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["claude_code", "codex", "other"]
        );
        let text = connections.to_string();
        assert!(text.contains("LOG_INBOX_API_KEY") && text.contains("{{INGEST_URL}}"));
        assert!(!text.contains(&credentials.session_token));

        let saved = json_response(
            app.clone(),
            "PUT",
            "/api/v2/settings/agent-guidance",
            json!({"fields":["task_id","product"]}),
            Some(&cookie),
            Some(&credentials.csrf_token),
        )
        .await;
        assert_eq!(saved.status(), StatusCode::OK);
        assert_eq!(
            response_json(saved).await["fields"],
            json!(["task_id", "product"])
        );

        let path = format!("/api/v2/daily/{date}/evidence/{}/metadata", first.id);
        let corrected = json_response(
            app.clone(),
            "PUT",
            &path,
            json!({"field":"product","value":"Log Inbox"}),
            Some(&cookie),
            Some(&credentials.csrf_token),
        )
        .await;
        assert_eq!(corrected.status(), StatusCode::OK);
        assert_eq!(response_json(corrected).await["matched_events"], 2);
        let day = json_response(
            app.clone(),
            "GET",
            &format!("/api/v2/daily/{date}"),
            json!({}),
            Some(&cookie),
            None,
        )
        .await;
        let day = response_json(day).await;
        let received = day["automated_evidence"]["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|event| event["id"] == first.id)
            .unwrap();
        assert!(received["metadata"].get("product").is_none());
        assert_eq!(received["effective_metadata"]["product"], "Log Inbox");
        assert!(
            state
                .store
                .get_events_by_ids(std::slice::from_ref(&first.id))
                .unwrap()[0]
                .metadata
                .get("product")
                .is_none()
        );

        let removed = json_response(
            app,
            "DELETE",
            &path,
            json!({"field":"product"}),
            Some(&cookie),
            Some(&credentials.csrf_token),
        )
        .await;
        assert_eq!(removed.status(), StatusCode::OK);
        assert_eq!(response_json(removed).await["removed"], true);
        let _ = second;
        assert_eq!(
            state.store.agent_metadata_fields(&profile.id).unwrap(),
            vec!["task_id".to_owned(), "product".to_owned()]
        );
    }

    #[tokio::test]
    async fn scheduler_prepares_only_nonempty_due_days_without_writing_markdown() {
        let state = test_state();
        let profile = state
            .store
            .save_active_workspace_profile(
                state.workspace.root_binding(),
                "Europe/Stockholm",
                "Work Log",
                "{date}.md",
                None,
                "markdown",
                None,
            )
            .unwrap();
        state
            .store
            .save_daily_automation_settings(&profile.id, true, "00:15", 7, 30, 30, 30, None)
            .unwrap();
        state
            .store
            .insert_event(log_inbox_core::models::LogEventInput {
                timestamp: Some("2026-09-08T10:00:00Z".parse().unwrap()),
                source: "codex/test".to_owned(),
                level: Some("info".to_owned()),
                message: "Completed the scheduler test.".to_owned(),
                metadata: Some(serde_json::Map::from_iter([(
                    "task_id".to_owned(),
                    Value::from("scheduler-test"),
                )])),
                fingerprint: None,
            })
            .unwrap();

        reconcile_daily_schedule(&state, "2026-09-09T10:00:00Z".parse().unwrap())
            .await
            .unwrap();

        let runs = state.store.daily_schedule_runs(&profile.id, 14).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].local_date.to_string(), "2026-09-08");
        assert_eq!(runs[0].state, "completed");
        assert!(runs[0].last_error.is_none());
        let prepared_date = NaiveDate::from_ymd_opt(2026, 9, 8).unwrap();
        let revision = state
            .store
            .current_proposal_revision(&profile.id, prepared_date)
            .unwrap()
            .unwrap();
        let provenance = state
            .store
            .generation_revision_provenance(&revision.id)
            .unwrap()
            .unwrap();
        assert_eq!(provenance["preparation_mode"], "source_based");
        assert!(provenance.get("model").is_none());
        assert_eq!(
            state
                .store
                .daily_day(&profile.id, prepared_date)
                .unwrap()
                .unwrap()
                .generation_status,
            "ready"
        );
        assert!(
            !revision.content["workstreams"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert!(
            state
                .store
                .daily_day(&profile.id, NaiveDate::from_ymd_opt(2026, 9, 7).unwrap())
                .unwrap()
                .is_none()
        );
        assert!(!state.workspace.canonical_root().join("Work Log").exists());
    }

    #[tokio::test]
    async fn regeneration_refuses_to_replace_expired_evidence_with_a_partial_day() {
        let state = test_state();
        let profile = state
            .store
            .save_active_workspace_profile(
                state.workspace.root_binding(),
                "UTC",
                "Work Log",
                "{date}.md",
                None,
                "markdown",
                None,
            )
            .unwrap();
        let date = NaiveDate::from_ymd_opt(2026, 9, 9).unwrap();
        state
            .store
            .ensure_daily_day(date, "Work Log/2026-09-09.md", None)
            .unwrap();
        let original = state
            .store
            .insert_event(log_inbox_core::models::LogEventInput {
                timestamp: Some("2026-09-09T10:00:00Z".parse().unwrap()),
                source: "codex/test".to_owned(),
                level: Some("info".to_owned()),
                message: "Recorded the original decision.".to_owned(),
                metadata: None,
                fingerprint: None,
            })
            .unwrap();
        let snapshot = state
            .store
            .create_evidence_snapshot(&profile.id, date, std::slice::from_ref(&original.id))
            .unwrap();
        let original_revision = state
            .store
            .create_proposal_revision(
                &profile.id,
                date,
                Some(&snapshot.id),
                "generated",
                &json!({
                    "schema_version": 1,
                    "manual_entry_ids": [],
                    "open_questions": [],
                    "workstreams": [{
                        "id": "source:codex%2Ftest|task:retention",
                        "title": "Retention safety",
                        "evidence_event_ids": [original.id.clone()],
                        "canonical_links": [],
                        "outcome": [{"text": "Preserved the original decision.", "evidence_event_ids": [original.id.clone()]}],
                        "decision": [], "trade_off": [], "validation": [], "blocker": [], "follow_up": []
                    }]
                }),
            )
            .unwrap();
        let provenance = json!({"connection_id":"environment","provider":"Local", "model":"original", "fingerprint":"original"});
        state
            .store
            .set_generation_revision_provenance(&original_revision.id, &provenance)
            .unwrap();
        let retention = state
            .store
            .save_daily_automation_settings(&profile.id, false, "00:15", 7, 1, 30, 30, None)
            .unwrap();
        state
            .store
            .run_retention_maintenance(&retention, Utc::now() + Duration::days(2))
            .unwrap();
        assert!(
            state
                .store
                .snapshot_evidence(&snapshot.id)
                .unwrap()
                .iter()
                .all(|item| !item.available)
        );
        let unchanged = generate_daily_candidate(&state, date, false, None)
            .await
            .expect("an unchanged expired candidate remains usable");
        assert_eq!(unchanged.id, original_revision.id);
        let manual = state
            .store
            .create_manual_daily_entry(
                &profile.id,
                date,
                "Added owner-authored context after expiry.",
                &[],
            )
            .unwrap();
        let manual_revision = generate_daily_candidate(&state, date, false, None)
            .await
            .expect("manual notes can be attached without partial regeneration");
        assert_eq!(manual_revision.snapshot_id, Some(snapshot.id.clone()));
        assert_eq!(manual_revision.origin, "structured_edit");
        assert_eq!(
            state
                .store
                .generation_revision_provenance(&manual_revision.id)
                .unwrap()
                .unwrap(),
            provenance
        );
        assert!(
            serde_json::from_value::<DailyRevisionContent>(manual_revision.content.clone())
                .unwrap()
                .manual_entry_ids
                .contains(&manual.id)
        );
        let late = state
            .store
            .insert_event(log_inbox_core::models::LogEventInput {
                timestamp: Some("2026-09-09T11:00:00Z".parse().unwrap()),
                source: "codex/test".to_owned(),
                level: Some("info".to_owned()),
                message: "Arrived after the original evidence expired.".to_owned(),
                metadata: None,
                fingerprint: None,
            })
            .unwrap();

        let error = generate_daily_candidate(&state, date, true, None)
            .await
            .expect_err("partial regeneration must be refused");
        assert_eq!(error.status, StatusCode::CONFLICT);
        assert!(error.message.contains("expired"));
        assert_eq!(
            state
                .store
                .current_proposal_revision(&profile.id, date)
                .unwrap()
                .unwrap()
                .id,
            manual_revision.id
        );
        state
            .store
            .defer_daily_evidence(&profile.id, date, &manual_revision.id, &late.id)
            .expect("owner can leave the exact late event for later");
        let preserved = generate_daily_candidate(&state, date, false, None)
            .await
            .expect("deferred late evidence no longer blocks the preserved revision");
        assert_eq!(preserved.id, manual_revision.id);
    }

    #[tokio::test]
    async fn old_contract_partial_expiry_allows_manual_notes_without_inference() {
        use sha2::{Digest, Sha256};
        for contract in [
            "daily-structured-v2-batched",
            "daily-structured-v4-required-fact-schema",
            "daily-structured-v5-cited-facts",
            "daily-structured-v6-source-claims",
            "daily-structured-v7-source-fact-ledger",
            "daily-structured-v8-source-card-selection",
            "daily-structured-v9-source-slots",
            "daily-structured-v10-budgeted-source-choices",
            "daily-structured-v11-topic-highlights-and-history",
            "daily-structured-v12-compact-topic-bundles",
            "daily-structured-v13-source-context-topics",
            "daily-structured-v14-subject-labelled-topics",
            "daily-structured-v15-joint-subject-partition",
            "daily-structured-v16-fixed-card-partition",
            "daily-structured-v17-source-representatives",
            "daily-structured-v18-source-frontier",
            "daily-structured-v19-source-based",
            "daily-structured-v20-source-headings",
            "daily-structured-v21-source-highlights",
            "daily-structured-v22-source-outcomes",
            "daily-structured-v23-semantic-recap",
            "daily-structured-v24-direct-recap",
            "daily-structured-v25-grounded-recap",
            "daily-structured-v26-focused-recap",
        ] {
            let (mut state, profile, date) = generation_test_state();
            state.llm_config = Some(llm::LlmConfig::for_test("http://127.0.0.1:9"));
            let live = state
                .store
                .get_events_between(
                    "2026-09-09T00:00:00Z".parse().unwrap(),
                    "2026-09-10T00:00:00Z".parse().unwrap(),
                    500,
                )
                .unwrap()
                .events[0]
                .clone();
            let expired = state
                .store
                .insert_event(log_inbox_core::models::LogEventInput {
                    timestamp: Some(live.timestamp),
                    source: live.source.clone(),
                    level: None,
                    message: "Earlier retained fact".into(),
                    metadata: None,
                    fingerprint: None,
                })
                .unwrap();
            let snapshot = state
                .store
                .create_evidence_snapshot(&profile.id, date, &[live.id.clone(), expired.id.clone()])
                .unwrap();
            let revision = state.store.create_proposal_revision(&profile.id, date, Some(&snapshot.id), "generated", &json!({
            "schema_version":1,"manual_entry_ids":[],"open_questions":[],
            "workstreams":[{"id":"retention","title":"Retained facts","evidence_event_ids":[live.id,expired.id],"canonical_links":[],
                "outcome":[{"text":"Existing retained outcome","evidence_event_ids":[live.id,expired.id]}],
                "decision":[],"trade_off":[],"validation":[],"blocker":[],"follow_up":[]}]
        })).unwrap();
            let config = state.llm_config.as_ref().unwrap();
            let legacy = json!({"base_url":config.base_url,"model":config.model,"credential_present":config.api_key.is_some(),"profile":config.profile,"contract":contract});
            let provenance = json!({"connection_id":"environment","model":config.model,"fingerprint":format!("{:x}", Sha256::digest(serde_json::to_vec(&legacy).unwrap()))});
            state
                .store
                .set_generation_revision_provenance(&revision.id, &provenance)
                .unwrap();
            let connection = rusqlite::Connection::open(state.store.database_path()).unwrap();
            connection
                .pragma_update(None, "foreign_keys", "ON")
                .unwrap();
            connection
                .execute("DELETE FROM log_events WHERE id = ?1", [&expired.id])
                .unwrap();
            assert_eq!(
                state
                    .store
                    .snapshot_evidence(&snapshot.id)
                    .unwrap()
                    .iter()
                    .filter(|item| item.available)
                    .count(),
                1
            );
            let manual = state
                .store
                .create_manual_daily_entry(&profile.id, date, "Additional owner context", &[])
                .unwrap();
            // The new omitted-mode default must permit a safe historical amendment,
            // retaining its semantic provenance instead of relabeling it source-based.
            let guard = state
                .daily_generation_lock
                .clone()
                .try_lock_owned()
                .unwrap();
            let (attempt, _) = generation::begin(&state, date, "manual").unwrap();
            let implicit = generation::run(&state, date, false, None, attempt, guard)
                .await
                .unwrap();
            assert_eq!(
                state
                    .store
                    .generation_revision_provenance(&implicit.id)
                    .unwrap(),
                Some(provenance.clone())
            );
            assert_eq!(
                revision_preparation_mode(&state, &implicit.id).unwrap(),
                llm::PreparationMode::Semantic
            );
            let guard = state
                .daily_generation_lock
                .clone()
                .try_lock_owned()
                .unwrap();
            let (mut attempt, _) = generation::begin(&state, date, "manual").unwrap();
            attempt.preparation_mode_explicit = true;
            let error = generation::run(&state, date, false, None, attempt, guard)
                .await
                .unwrap_err();
            assert_eq!(error.status, StatusCode::CONFLICT);
            assert!(error.message.contains("expired"));
            if contract == "daily-structured-v18-source-frontier" {
                state
                    .store
                    .create_manual_daily_entry(
                        &profile.id,
                        date,
                        "Another owner note through the ordinary browser request",
                        &[],
                    )
                    .unwrap();
                let credentials = generate_session_credentials();
                state
                    .store
                    .create_dashboard_session(
                        &credentials,
                        &["draft:generate".into(), "logs:read".into()],
                        Utc::now(),
                        Duration::hours(1),
                        Duration::hours(1),
                    )
                    .unwrap();
                let cookie = format!("log_inbox_session={}", credentials.session_token);
                let app = build_router(state.clone());
                let response = json_response(
                    app.clone(),
                    "POST",
                    &format!("/api/v2/daily/{date}/generate"),
                    json!({"replace_edited":false}),
                    Some(&cookie),
                    Some(&credentials.csrf_token),
                )
                .await;
                assert_eq!(response.status(), StatusCode::ACCEPTED);
                wait_for_generation(&app, &cookie, &date.to_string()).await;
                let amended = state
                    .store
                    .current_proposal_revision(&profile.id, date)
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    state
                        .store
                        .generation_revision_provenance(&amended.id)
                        .unwrap(),
                    Some(provenance.clone())
                );
                assert_eq!(
                    revision_preparation_mode(&state, &amended.id).unwrap(),
                    llm::PreparationMode::Semantic
                );
            }
            let amended = generate_daily_candidate(&state, date, false, None)
                .await
                .expect("contract-only change must not require inference from partial evidence");
            assert_eq!(amended.snapshot_id, Some(snapshot.id));
            assert_eq!(amended.origin, "structured_edit");
            assert!(
                serde_json::from_value::<DailyRevisionContent>(amended.content)
                    .unwrap()
                    .manual_entry_ids
                    .contains(&manual.id)
            );
            assert_eq!(
                state
                    .store
                    .generation_revision_provenance(&amended.id)
                    .unwrap(),
                Some(provenance)
            );
        }
    }

    #[test]
    fn apply_identity_separates_projection_approval_from_legacy_and_other_projections() {
        let base = json!({"expected_revision_id":"revision_synthetic","expected_revision_content_hash":"a","destination_path":"Synthetic.md","expected_old_block_hash":null,"intended_new_block_hash":"b","expected_target_exists":false,"expected_original_content_hash":"c","expected_updated_content_hash":"d"});
        let legacy: ApplyDailyRequest = serde_json::from_value(base.clone()).unwrap();
        let date = NaiveDate::from_ymd_opt(2026, 9, 9).unwrap();
        let legacy_id = apply_operation_id("synthetic", date, &legacy);
        let mut a = base.clone();
        a["expected_review_projection_hash"] = json!("projection-a");
        let a: ApplyDailyRequest = serde_json::from_value(a).unwrap();
        let mut b = base;
        b["expected_review_projection_hash"] = json!("projection-b");
        let b: ApplyDailyRequest = serde_json::from_value(b).unwrap();
        assert_ne!(legacy_id, apply_operation_id("synthetic", date, &a));
        assert_ne!(
            apply_operation_id("synthetic", date, &a),
            apply_operation_id("synthetic", date, &b)
        );
        assert_eq!(
            apply_operation_id("synthetic", date, &a),
            apply_operation_id("synthetic", date, &a)
        );
    }

    #[tokio::test]
    async fn apply_preview_is_exact_read_only_and_rejects_stale_manual_evidence() {
        let state = test_state();
        state
            .store
            .set_owner_secret_hash(&hash_owner_secret("owner-secret-for-tests").unwrap())
            .unwrap();
        let workspace_root = state.workspace.canonical_root().to_owned();
        let app = build_router(state);
        let login = json_response(
            app.clone(),
            "POST",
            "/api/v2/auth/login",
            json!({"owner_secret": "owner-secret-for-tests"}),
            None,
            None,
        )
        .await;
        let cookie = login
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        let csrf = response_json(login).await["csrf_token"]
            .as_str()
            .unwrap()
            .to_owned();
        let settings = json!({
            "timezone": "UTC",
            "daily_root": "Work Log",
            "daily_pattern": "{year}/{month_name}/Daily {date}.md",
            "template_path": null,
            "link_style": "markdown"
        });
        let preview = json_response(
            app.clone(),
            "POST",
            "/api/v2/settings/workspace/preview",
            settings,
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        let preview = response_json(preview).await;
        let saved = json_response(
            app.clone(),
            "PUT",
            "/api/v2/settings/workspace",
            json!({
                "settings": preview["settings"],
                "preview_digest": preview["preview_digest"],
                "expected_profile_id": null,
                "expected_updated_at": null
            }),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(saved.status(), StatusCode::OK);

        let manual = json_response(
            app.clone(),
            "POST",
            "/api/v2/daily/2026-09-09/manual",
            json!({"text": "Reviewed the safe Apply boundary.", "references": []}),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(manual.status(), StatusCode::CREATED);
        let generated = json_response(
            app.clone(),
            "POST",
            "/api/v2/daily/2026-09-09/generate",
            json!({}),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(generated.status(), StatusCode::ACCEPTED);
        wait_for_generation(&app, &cookie, "2026-09-09").await;

        let apply_preview = json_response(
            app.clone(),
            "GET",
            "/api/v2/daily/2026-09-09/apply-preview",
            json!({}),
            Some(&cookie),
            None,
        )
        .await;
        let apply_preview_status = apply_preview.status();
        let apply_preview = response_json(apply_preview).await;
        assert_eq!(apply_preview_status, StatusCode::OK, "{apply_preview}");
        assert_eq!(apply_preview["will_create_note"], true);
        assert!(
            apply_preview["next_block"]
                .as_str()
                .unwrap()
                .contains("Reviewed the safe Apply boundary.")
        );
        assert!(!workspace_root.join("Work Log").exists());

        let approval = json!({
            "expected_revision_id": apply_preview["revision_id"],
            "expected_review_projection_hash": apply_preview["review_projection_hash"],
            "expected_revision_content_hash": apply_preview["revision_content_hash"],
            "destination_path": apply_preview["destination_path"],
            "expected_old_block_hash": apply_preview["expected_old_block_hash"],
            "intended_new_block_hash": apply_preview["intended_new_block_hash"],
            "expected_target_exists": apply_preview["expected_target_exists"],
            "expected_original_content_hash": apply_preview["expected_original_content_hash"],
            "expected_updated_content_hash": apply_preview["updated_content_hash"]
        });
        let review_request = json!({"expected_revision_id":apply_preview["revision_id"],"expected_revision_content_hash":apply_preview["revision_content_hash"],"expected_review_projection_hash":apply_preview["review_projection_hash"]});
        let denied = json_response(
            app.clone(),
            "POST",
            "/api/v2/daily/2026-09-09/review",
            review_request.clone(),
            None,
            None,
        )
        .await;
        assert!(!denied.status().is_success());
        let denied = json_response(
            app.clone(),
            "POST",
            "/api/v2/daily/2026-09-09/review",
            review_request.clone(),
            Some(&cookie),
            None,
        )
        .await;
        assert!(!denied.status().is_success());
        let marked = json_response(
            app.clone(),
            "POST",
            "/api/v2/daily/2026-09-09/review",
            review_request,
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(marked.status(), StatusCode::OK);
        let marked = response_json(marked).await;
        assert!(
            !workspace_root.join("Work Log").exists(),
            "review never writes Markdown"
        );
        let denied = json_response(
            app.clone(),
            "POST",
            "/api/v2/daily/2026-09-09/apply",
            approval.clone(),
            Some(&cookie),
            None,
        )
        .await;
        assert!(!denied.status().is_success());
        let mut stale = approval.clone();
        stale["expected_review_projection_hash"] = json!("stale-projection");
        let rejected = json_response(
            app.clone(),
            "POST",
            "/api/v2/daily/2026-09-09/apply",
            stale,
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(rejected.status(), StatusCode::CONFLICT);
        assert!(!workspace_root.join("Work Log").exists());
        let applied = json_response(
            app.clone(),
            "POST",
            "/api/v2/daily/2026-09-09/apply",
            approval.clone(),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(applied.status(), StatusCode::OK);
        let applied = response_json(applied).await;
        assert_eq!(applied["operation"]["state"], "finalized");
        assert!(applied["operation"].get("recovery_payload").is_none());
        assert!(applied["operation"].get("recovery_path").is_none());
        assert!(applied["operation"].get("temporary_name").is_none());
        let reviewed = json_response(
            app.clone(),
            "GET",
            "/api/v2/daily/2026-09-09",
            json!({}),
            Some(&cookie),
            None,
        )
        .await;
        let reviewed = response_json(reviewed).await;
        assert_eq!(
            reviewed["reviewed_revision"]["reviewed_at"],
            marked["reviewed_revision"]["reviewed_at"],
            "Apply preserves an already-current review time"
        );
        let destination = apply_preview["destination_path"].as_str().unwrap();
        let written = std::fs::read_to_string(workspace_root.join(destination)).unwrap();
        assert!(written.contains("Reviewed the safe Apply boundary."));
        let reapplied = json_response(
            app.clone(),
            "POST",
            "/api/v2/daily/2026-09-09/apply",
            approval,
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(reapplied.status(), StatusCode::OK);
        assert_eq!(response_json(reapplied).await["idempotent"], true);

        // Reviewing the already-applied current revision obtains a new approval
        // against the current file, rather than replaying the original request.
        let repeat_preview = json_response(
            app.clone(),
            "GET",
            "/api/v2/daily/2026-09-09/apply-preview",
            json!({}),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(repeat_preview.status(), StatusCode::OK);
        let repeat_preview = response_json(repeat_preview).await;
        let repeat_apply = json_response(
            app.clone(),
            "POST",
            "/api/v2/daily/2026-09-09/apply",
            json!({
                "expected_revision_id": repeat_preview["revision_id"],
                "expected_revision_content_hash": repeat_preview["revision_content_hash"],
                "destination_path": repeat_preview["destination_path"],
                "expected_old_block_hash": repeat_preview["expected_old_block_hash"],
                "intended_new_block_hash": repeat_preview["intended_new_block_hash"],
                "expected_target_exists": repeat_preview["expected_target_exists"],
                "expected_original_content_hash": repeat_preview["expected_original_content_hash"],
                "expected_updated_content_hash": repeat_preview["updated_content_hash"]
            }),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(repeat_apply.status(), StatusCode::OK);
        assert_eq!(
            response_json(repeat_apply).await["operation"]["state"],
            "finalized"
        );
        assert_eq!(
            std::fs::read_to_string(workspace_root.join(destination)).unwrap(),
            written
        );

        let newer_manual = json_response(
            app.clone(),
            "POST",
            "/api/v2/daily/2026-09-09/manual",
            json!({"text": "This makes the candidate stale.", "references": []}),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(newer_manual.status(), StatusCode::CREATED);
        let stale = json_response(
            app.clone(),
            "GET",
            "/api/v2/daily/2026-09-09/apply-preview",
            json!({}),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(stale.status(), StatusCode::CONFLICT);

        let regenerated = json_response(
            app.clone(),
            "POST",
            "/api/v2/daily/2026-09-09/generate",
            json!({}),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(regenerated.status(), StatusCode::ACCEPTED);
        wait_for_generation(&app, &cookie, "2026-09-09").await;
        let newer_preview = json_response(
            app.clone(),
            "GET",
            "/api/v2/daily/2026-09-09/apply-preview",
            json!({}),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(newer_preview.status(), StatusCode::OK);
        let newer_preview = response_json(newer_preview).await;
        let target = workspace_root.join(destination);
        let mut externally_edited = std::fs::read(&target).unwrap();
        externally_edited.extend_from_slice(b"\nUser edit after preview.\n");
        std::fs::write(&target, &externally_edited).unwrap();
        let rejected_apply = json_response(
            app.clone(),
            "POST",
            "/api/v2/daily/2026-09-09/apply",
            json!({
                "expected_revision_id": newer_preview["revision_id"],
                "expected_revision_content_hash": newer_preview["revision_content_hash"],
                "destination_path": newer_preview["destination_path"],
                "expected_old_block_hash": newer_preview["expected_old_block_hash"],
                "intended_new_block_hash": newer_preview["intended_new_block_hash"],
                "expected_target_exists": newer_preview["expected_target_exists"],
                "expected_original_content_hash": newer_preview["expected_original_content_hash"],
                "expected_updated_content_hash": newer_preview["updated_content_hash"]
            }),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(rejected_apply.status(), StatusCode::CONFLICT);
        assert_eq!(std::fs::read(&target).unwrap(), externally_edited);
    }

    #[tokio::test]
    async fn verified_changed_file_can_be_explicitly_superseded_without_losing_outside_edits() {
        let state = test_state();
        state
            .store
            .set_owner_secret_hash(&hash_owner_secret("synthetic-owner-secret").unwrap())
            .unwrap();
        let profile = state
            .store
            .save_active_workspace_profile(
                state.workspace.root_binding(),
                "UTC",
                "Work Log",
                "{date}.md",
                None,
                "markdown",
                None,
            )
            .unwrap();
        let date = NaiveDate::from_ymd_opt(2026, 9, 9).unwrap();
        let day = state
            .store
            .ensure_daily_day(date, "Work Log/2026-09-09.md", None)
            .unwrap();
        state
            .store
            .freeze_daily_template(&profile.id, date, None)
            .unwrap();
        let note = state
            .store
            .create_manual_daily_entry(&profile.id, date, "Synthetic approved note", &[])
            .unwrap();
        state
            .store
            .create_proposal_revision(
                &profile.id,
                date,
                None,
                "manual",
                &json!({"schema_version":1,"manual_entry_ids":[note.id]}),
            )
            .unwrap();
        let material = daily_apply_material(&state, date).unwrap();
        let old = state
            .store
            .prepare_apply_operation(&PrepareApplyOperation {
                id: "apply_synthetic_interrupted".into(),
                workspace_id: profile.id.clone(),
                local_date: date,
                revision_id: material.revision.id.clone(),
                revision_content_hash: material.revision.content_hash.clone(),
                destination_path: day.destination_path.clone(),
                expected_old_block_hash: material.plan.expected_old_block_hash.clone(),
                intended_new_block_hash: material.plan.intended_new_block_hash.clone(),
                expected_target_exists: false,
                expected_original_content_hash: daily_writer::digest(&material.original_content),
                intended_updated_content_hash: daily_writer::digest(&material.plan.updated_content),
                temporary_name: daily_writer::temporary_name(
                    Path::new(&day.destination_path),
                    "apply_synthetic_interrupted",
                )
                .unwrap(),
                recovery_payload: Some(material.original_content),
                recovery_path: None,
            })
            .unwrap();
        state
            .store
            .transition_apply_operation(&old.id, "prepared", "writing", None)
            .unwrap();
        let target = state.workspace.canonical_root().join(&day.destination_path);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        let outside = b"Owner outside edit\r\n";
        std::fs::write(&target, outside).unwrap();
        assert!(
            !public_apply_operation(&old)["can_preview_again"]
                .as_bool()
                .unwrap()
        );
        let app = build_router(state.clone());
        let login = json_response(
            app.clone(),
            "POST",
            "/api/v2/auth/login",
            json!({"owner_secret":"synthetic-owner-secret"}),
            None,
            None,
        )
        .await;
        let cookie = login
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        let csrf = response_json(login).await["csrf_token"]
            .as_str()
            .unwrap()
            .to_owned();
        let uri = "/api/v2/daily/2026-09-09";
        let approval = |p: &Value| json!({"expected_revision_id":p["revision_id"],"expected_revision_content_hash":p["revision_content_hash"],"expected_review_projection_hash":p["review_projection_hash"],"destination_path":p["destination_path"],"expected_old_block_hash":p["expected_old_block_hash"],"intended_new_block_hash":p["intended_new_block_hash"],"expected_target_exists":p["expected_target_exists"],"expected_original_content_hash":p["expected_original_content_hash"],"expected_updated_content_hash":p["updated_content_hash"]});
        let preview = response_json(
            json_response(
                app.clone(),
                "GET",
                &format!("{uri}/apply-preview"),
                json!({}),
                Some(&cookie),
                None,
            )
            .await,
        )
        .await;
        let blocked = json_response(
            app.clone(),
            "POST",
            &format!("{uri}/apply"),
            approval(&preview),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(
            blocked.status(),
            StatusCode::CONFLICT,
            "unverified interruption stays blocked"
        );
        let verify_uri = format!("{uri}/apply/{}/retry", old.id);
        let verified = json_response(
            app.clone(),
            "POST",
            &verify_uri,
            json!({}),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(verified.status(), StatusCode::OK);
        assert_eq!(
            response_json(verified).await["operation"]["can_preview_again"],
            true
        );
        assert_eq!(
            std::fs::read(&target).unwrap(),
            outside,
            "verification never overwrites a conflict"
        );
        let public =
            public_apply_operation(&state.store.apply_operation(&old.id).unwrap().unwrap());
        assert!(
            !public["failure_reason"]
                .as_str()
                .unwrap()
                .contains("verified_conflict:")
        );
        // A newly changed file cannot use an earlier conflict verification.
        let outside = b"Owner outside edit\r\nSecond independent edit\r\n";
        std::fs::write(&target, outside).unwrap();
        let fresh = response_json(
            json_response(
                app.clone(),
                "GET",
                &format!("{uri}/apply-preview"),
                json!({}),
                Some(&cookie),
                None,
            )
            .await,
        )
        .await;
        let blocked = json_response(
            app.clone(),
            "POST",
            &format!("{uri}/apply"),
            approval(&fresh),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(
            blocked.status(),
            StatusCode::CONFLICT,
            "new file identity requires fresh verification"
        );
        let verified = json_response(
            app.clone(),
            "POST",
            &verify_uri,
            json!({}),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(verified.status(), StatusCode::OK);
        let fresh = response_json(
            json_response(
                app.clone(),
                "GET",
                &format!("{uri}/apply-preview"),
                json!({}),
                Some(&cookie),
                None,
            )
            .await,
        )
        .await;
        let mut unbound = approval(&fresh);
        unbound
            .as_object_mut()
            .unwrap()
            .remove("expected_review_projection_hash");
        let blocked = json_response(
            app.clone(),
            "POST",
            &format!("{uri}/apply"),
            unbound,
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(
            blocked.status(),
            StatusCode::CONFLICT,
            "legacy approvals cannot supersede journals"
        );
        let confirmed = json_response(
            app.clone(),
            "POST",
            &format!("{uri}/apply"),
            approval(&fresh),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        let status = confirmed.status();
        let confirmed = response_json(confirmed).await;
        assert_eq!(status, StatusCode::OK, "{confirmed}");
        assert_eq!(confirmed["operation"]["state"], "finalized");
        let written = std::fs::read(&target).unwrap();
        assert!(written.starts_with(outside));
        assert!(
            String::from_utf8(written.clone())
                .unwrap()
                .contains("Synthetic approved note")
        );
        let retained = state.store.apply_operation(&old.id).unwrap().unwrap();
        assert_eq!(retained.state, "failed");
        assert_eq!(retained.recovery_payload, old.recovery_payload);
        assert!(
            retained
                .failure_reason
                .unwrap()
                .contains("superseded by explicitly confirmed Apply")
        );
        let retry = json_response(
            app.clone(),
            "POST",
            &verify_uri,
            json!({}),
            Some(&cookie),
            Some(&csrf),
        )
        .await;
        assert_eq!(
            retry.status(),
            StatusCode::CONFLICT,
            "superseded journal cannot be resurrected"
        );
        assert_eq!(std::fs::read(target).unwrap(), written);
        assert!(
            state
                .store
                .reviewed_daily_revision(&profile.id, date)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn startup_recovery_commits_an_exact_journaled_temporary() {
        let state = test_state();
        let workspace = &state.workspace;
        let profile = state
            .store
            .save_active_workspace_profile(
                workspace.root_binding(),
                "UTC",
                "Work Log",
                "{date}.md",
                None,
                "markdown",
                None,
            )
            .unwrap();
        let date = NaiveDate::from_ymd_opt(2026, 9, 9).unwrap();
        let day = state
            .store
            .ensure_daily_day(date, "Work Log/2026-09-09.md", None)
            .unwrap();
        let revision = state
            .store
            .create_proposal_revision(
                &profile.id,
                date,
                None,
                "advanced_markdown",
                &json!("Reviewed Daily"),
            )
            .unwrap();
        let plan = daily_writer::plan_managed_block(None, &day.block_id, "Reviewed Daily", "Daily")
            .unwrap();
        let operation = state
            .store
            .prepare_apply_operation(&PrepareApplyOperation {
                id: "apply_recovery_test".to_owned(),
                workspace_id: profile.id.clone(),
                local_date: date,
                revision_id: revision.id.clone(),
                revision_content_hash: revision.content_hash.clone(),
                destination_path: day.destination_path.clone(),
                expected_old_block_hash: None,
                intended_new_block_hash: plan.intended_new_block_hash.clone(),
                expected_target_exists: false,
                expected_original_content_hash: daily_writer::digest(b""),
                intended_updated_content_hash: daily_writer::digest(&plan.updated_content),
                temporary_name: daily_writer::temporary_name(
                    std::path::Path::new(&day.destination_path),
                    "apply_recovery_test",
                )
                .unwrap(),
                recovery_payload: Some(Vec::new()),
                recovery_path: None,
            })
            .unwrap();
        state
            .store
            .transition_apply_operation(&operation.id, "prepared", "writing", None)
            .unwrap();
        let target = workspace.canonical_root().join(&day.destination_path);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(
            target.parent().unwrap().join(
                operation
                    .temporary_name
                    .as_deref()
                    .expect("temporary identity exists"),
            ),
            &plan.updated_content,
        )
        .unwrap();

        recover_daily_applies(&state);

        assert_eq!(
            state
                .store
                .apply_operation(&operation.id)
                .unwrap()
                .unwrap()
                .state,
            "finalized"
        );
        assert_eq!(
            state
                .store
                .daily_day(&profile.id, date)
                .unwrap()
                .unwrap()
                .review_status,
            "applied"
        );
        assert_eq!(std::fs::read(target).unwrap(), plan.updated_content);
    }

    #[test]
    fn active_workspace_checks_detect_replacement_after_startup() {
        let state = test_state();
        let root = state.workspace.canonical_root().to_owned();
        state
            .store
            .save_active_workspace_profile(
                state.workspace.root_binding(),
                "UTC",
                "Work Log",
                "{date}.md",
                None,
                "markdown",
                None,
            )
            .unwrap();
        let previous = root.with_extension("replaced");
        std::fs::rename(&root, &previous).unwrap();
        std::fs::create_dir(&root).unwrap();

        let error = active_refocus_workspace(&state)
            .expect_err("a replacement at the same configured path must require review");
        assert_eq!(error.status, StatusCode::CONFLICT);
        assert!(error.message.contains("mounted workspace has changed"));

        std::fs::remove_dir_all(root).unwrap();
        std::fs::remove_dir_all(previous).unwrap();
    }

    #[test]
    fn refocus_boundary_rejects_untrusted_hosts_and_origins() {
        let config = RefocusConfig {
            allowed_hosts: HashSet::from(["localhost:8788".to_owned()]),
            allowed_origins: HashSet::from(["http://localhost:8788".to_owned()]),
        };
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, "localhost:8788".parse().unwrap());
        headers.insert(header::ORIGIN, "http://localhost:8788".parse().unwrap());
        assert!(validate_request_boundary(&config, &headers, true).is_ok());
        headers.insert(header::ORIGIN, "https://attacker.example".parse().unwrap());
        assert!(validate_request_boundary(&config, &headers, true).is_err());
        headers.insert(header::ORIGIN, "http://localhost:8788".parse().unwrap());
        headers.insert(header::HOST, "attacker.example".parse().unwrap());
        assert!(validate_request_boundary(&config, &headers, false).is_err());
    }

    #[test]
    fn extracts_only_the_named_dashboard_cookie() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            "theme=dark; log_inbox_session=session_test; other=value"
                .parse()
                .unwrap(),
        );
        assert_eq!(session_cookie(&headers), Some("session_test"));
    }

    #[test]
    fn cookie_security_follows_the_validated_request_origin() {
        let mut headers = HeaderMap::new();
        headers.insert(header::ORIGIN, "http://localhost:8788".parse().unwrap());
        assert!(!request_uses_https(&headers));
        headers.insert(header::ORIGIN, "https://logs.example.test".parse().unwrap());
        assert!(request_uses_https(&headers));
    }

    #[test]
    fn frozen_daily_windows_ignore_later_workspace_timezone_changes() {
        let date = NaiveDate::from_ymd_opt(2026, 3, 29).unwrap();
        let created_at: DateTime<Utc> = "2026-01-01T00:00:00Z".parse().unwrap();
        let profile = log_inbox_core::models::WorkspaceProfile {
            markdown_sync_enabled: true,
            id: "workspace_test".to_owned(),
            status: "active".to_owned(),
            root_binding: "root".to_owned(),
            timezone: "America/New_York".to_owned(),
            daily_root: "Journal".to_owned(),
            daily_pattern: "{date}.md".to_owned(),
            template_path: None,
            link_style: "markdown".to_owned(),
            created_at,
            updated_at: created_at,
        };
        let stockholm = resolve_day(date, "Europe/Stockholm").unwrap();
        let frozen = log_inbox_core::models::DailyDay {
            workspace_id: profile.id.clone(),
            local_date: date,
            timezone: stockholm.timezone.clone(),
            start_utc: stockholm.start_utc,
            end_utc: stockholm.end_utc,
            destination_path: "Old Journal/2026-03-29.md".to_owned(),
            template_revision: None,
            block_id: "day_test".to_owned(),
            generation_status: "ready".to_owned(),
            review_status: "in_review".to_owned(),
            freshness: "current".to_owned(),
            current_revision_id: Some("revision_test".to_owned()),
            created_at,
            updated_at: created_at,
        };

        let effective = effective_daily_window(date, &profile, Some(&frozen)).unwrap();

        assert_eq!(effective.timezone, "Europe/Stockholm");
        assert_eq!(effective.start_utc, stockholm.start_utc);
        assert_eq!(effective.end_utc, stockholm.end_utc);
        assert_eq!(effective.destination_path, frozen.destination_path);
    }
}

#[cfg(test)]
mod hook_tests {
    use std::{path::PathBuf, process::Command};

    fn on_path(program: &str) -> bool {
        Command::new(program)
            .arg("--version")
            .output()
            .map(|out| out.status.success())
            .unwrap_or(false)
    }

    fn run(dir: &PathBuf, program: &str, args: &[&str]) -> String {
        let out = Command::new(program)
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap_or_else(|err| panic!("failed to run {program}: {err}"));
        assert!(
            out.status.success(),
            "{program} {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    #[test]
    fn hook_reports_main_repo_name_for_a_linked_worktree() {
        if !on_path("git") || !on_path("python3") {
            return;
        }
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "log-inbox-hook-test-{}-{nanos}",
            std::process::id()
        ));
        let main_repo = root.join("mainrepo");
        std::fs::create_dir_all(&main_repo).expect("create temp repo dir");

        run(&main_repo, "git", &["init", "-q"]);
        run(
            &main_repo,
            "git",
            &[
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "user.name=Test",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "init",
            ],
        );
        let worktree = root.join("wt-feature");
        run(
            &main_repo,
            "git",
            &["worktree", "add", "-q", worktree.to_str().unwrap()],
        );

        let hook = format!(
            "{}/assets/claude-code-log-inbox.py",
            env!("CARGO_MANIFEST_DIR")
        );
        let script = r#"
import importlib.util, sys
spec = importlib.util.spec_from_file_location("hook", sys.argv[1])
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)
repo, worktree = module.git_identity(sys.argv[2])
print(repo)
print(worktree)
"#;
        let out = run(
            &root,
            "python3",
            &["-c", script, &hook, worktree.to_str().unwrap()],
        );
        let _ = std::fs::remove_dir_all(&root);

        let mut lines = out.lines();
        assert_eq!(lines.next(), Some("mainrepo"));
        assert_eq!(lines.next(), Some("wt-feature"));
    }
}

#[cfg(test)]
mod live_model_replay {
    use super::*;

    /// Needs LOG_INBOX_REPLAY_DB (a copy), LOG_INBOX_LLM_MASTER_KEY_FILE,
    /// LOG_INBOX_REPLAY_OUT and LOG_INBOX_REPLAY_DATE. Never prints credentials.
    #[tokio::test]
    #[ignore]
    async fn replay_real_recap_request() {
        let store = Store::open(std::env::var("LOG_INBOX_REPLAY_DB").unwrap().into()).unwrap();
        let workspace = store.active_workspace_profile().unwrap().unwrap().id;
        let mut state = knowledge_destination_tests::test_state_for_replay();
        state.store = store;
        let model = providers::resolve(&state, &workspace, None, None)
            .await
            .map_err(|_| "model resolution failed")
            .unwrap()
            .unwrap();
        llm::live_db_replay::replay_recap(
            &model.config,
            &std::env::var("LOG_INBOX_REPLAY_DATE").unwrap(),
        )
        .await;
    }

    /// Same inputs as /api/v2/time-report/rewrite, without saving overrides.
    #[tokio::test]
    #[ignore]
    async fn replay_real_time_report_rewrite() {
        let store = Store::open(std::env::var("LOG_INBOX_REPLAY_DB").unwrap().into()).unwrap();
        let profile = store.active_workspace_profile().unwrap().unwrap();
        let date = std::env::var("LOG_INBOX_REPLAY_DATE")
            .unwrap()
            .parse()
            .unwrap();
        let report = store
            .time_report(
                &profile.id,
                &profile.timezone,
                date,
                date,
                log_inbox_core::time_report::PeriodFilters::default(),
            )
            .unwrap();
        let rows = report
            .days
            .into_iter()
            .flat_map(|day| day.rows)
            .filter(|row| {
                !row.flags.contains(&"lifecycle_only") && !row.manual && !row.event_ids.is_empty()
            })
            .take(12)
            .collect::<Vec<_>>();
        let inputs = rows
            .iter()
            .map(|row| {
                let events = store.get_events_by_ids(&row.event_ids).unwrap();
                llm::TimeSheetRowInput {
                    project: row.project.clone(),
                    work_item: row.work_item.clone(),
                    reports: events
                        .iter()
                        .rev()
                        .filter(|event| !log_inbox_core::time_report::is_lifecycle_signal(event))
                        .map(|event| {
                            log_inbox_core::redaction::redact_text(
                                event
                                    .metadata
                                    .get("outcome")
                                    .and_then(Value::as_str)
                                    .unwrap_or(&event.message),
                            )
                        })
                        .collect(),
                }
            })
            .collect::<Vec<_>>();
        let mut state = knowledge_destination_tests::test_state_for_replay();
        state.store = store;
        let model = providers::resolve(&state, &profile.id, None, None)
            .await
            .map_err(|_| "model resolution failed")
            .unwrap()
            .unwrap();
        let result = llm::describe_time_sheet_rows(&model.config, &inputs).await;
        eprintln!(
            "rows={} ok={} err={:?}",
            inputs.len(),
            result.is_ok(),
            result.as_ref().err()
        );
    }
}
