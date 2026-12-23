use crate::{
    daily::resolve_day,
    manual_entry::MANUAL_SOURCE,
    models::{
        ApplyOperation, ContextComparison, ContextComparisonDecision, DailyAutomationSettings,
        DailyDay, DailyDismissal, DailyEvidenceDeferral, DailyOverviewFacts, DailyRevisionContent,
        DailyScheduleRun, DailyTemplateSnapshot, DailyWorkstream, EvidenceSnapshot,
        ManualDailyEntry, PrepareApplyOperation, ProposalRevision, RetentionReport,
        SnapshotEvidence,
    },
    store::Store,
};
use anyhow::{Context, Result};
use chrono::{DateTime, Duration, NaiveDate, NaiveTime, Utc};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// How many events of one day the Daily view, generation and Apply load.
/// The overview's "new updates" count reads the same window so both agree.
pub const DAILY_EVIDENCE_LIMIT: usize = 500;

impl Store {
    pub fn daily_review_projection_hash(&self, workspace: &str, date: NaiveDate) -> Result<String> {
        review_projection_on(&self.connect()?, workspace, date)
    }

    pub fn reviewed_daily_revision(
        &self,
        workspace: &str,
        date: NaiveDate,
    ) -> Result<Option<Value>> {
        self.connect()?.query_row(
            "SELECT v.revision_id, v.content_hash, v.projection_hash, v.preview_markdown, v.reviewed_at, r.revision_number FROM daily_revision_reviews v JOIN proposal_revisions r ON r.id=v.revision_id WHERE v.workspace_id=?1 AND v.local_date=?2 ORDER BY v.reviewed_at DESC, v.rowid DESC LIMIT 1",
            params![workspace, date.to_string()], |row| Ok(serde_json::json!({
                "revision_id":row.get::<_,String>(0)?, "content_hash":row.get::<_,String>(1)?,
                "projection_hash":row.get::<_,String>(2)?, "preview_markdown":row.get::<_,String>(3)?,
                "reviewed_at":row.get::<_,String>(4)?, "revision_number":row.get::<_,i64>(5)?
            }))).optional().map_err(Into::into)
    }

    pub fn mark_daily_revision_reviewed(
        &self,
        workspace: &str,
        date: NaiveDate,
        revision: &str,
        content_hash: &str,
        projection_hash: &str,
        markdown: &str,
    ) -> Result<()> {
        let mut conn = self.connect()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let (current, stored_hash, content, snapshot, freshness): (String,String,String,Option<String>,String) = tx.query_row(
            "SELECT r.id,r.content_hash,r.content_json,r.snapshot_id,d.freshness FROM daily_days d JOIN proposal_revisions r ON r.id=d.current_revision_id WHERE d.workspace_id=?1 AND d.local_date=?2",
            params![workspace,date.to_string()], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))?;
        anyhow::ensure!(
            current == revision && stored_hash == content_hash,
            "current proposal revision changed"
        );
        anyhow::ensure!(
            review_projection_on(&tx, workspace, date)? == projection_hash,
            "Daily review projection changed; reload before reviewing"
        );
        let _ = freshness;
        let parsed: Value = serde_json::from_str(&content)?;
        if let Some(ids) = parsed.get("manual_entry_ids").and_then(Value::as_array) {
            let actual = manual_entries_on(&tx, workspace, date)?
                .into_iter()
                .map(|e| Value::String(e.id))
                .collect::<Vec<_>>();
            anyhow::ensure!(
                *ids == actual,
                "manual notes changed; regenerate before reviewing"
            );
        }
        let new_count: i64 = tx.query_row("SELECT count(*) FROM log_events e JOIN daily_days d ON d.workspace_id=?1 AND d.local_date=?2 WHERE e.timestamp>=d.start_utc AND e.timestamp<d.end_utc AND e.source!=?3 AND NOT EXISTS(SELECT 1 FROM evidence_snapshot_events s WHERE s.snapshot_id=?4 AND s.event_id=e.id) AND NOT EXISTS(SELECT 1 FROM daily_evidence_deferrals f WHERE f.workspace_id=?1 AND f.local_date=?2 AND f.revision_id=?5 AND f.event_id=e.id AND f.reopened_at IS NULL)",params![workspace,date.to_string(),MANUAL_SOURCE,snapshot,revision],|r|r.get(0))?;
        anyhow::ensure!(new_count == 0, "new Daily evidence is available");
        let latest: Option<String>=tx.query_row("SELECT projection_hash FROM daily_revision_reviews WHERE workspace_id=?1 AND local_date=?2 ORDER BY reviewed_at DESC,rowid DESC LIMIT 1",params![workspace,date.to_string()],|r|r.get(0)).optional()?;
        if latest.as_deref() == Some(projection_hash) {
            tx.commit()?;
            return Ok(());
        }
        tx.execute("INSERT OR IGNORE INTO daily_revision_reviews(revision_id,workspace_id,local_date,content_hash,projection_hash,preview_markdown,content_json,reviewed_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8) ON CONFLICT(revision_id,projection_hash) DO UPDATE SET reviewed_at=excluded.reviewed_at",params![revision,workspace,date.to_string(),content_hash,projection_hash,markdown,review_content_on(&tx,&content,snapshot.as_deref())?,Utc::now().to_rfc3339()])?;
        tx.commit()?;
        Ok(())
    }

    pub fn validate_daily_review_replay(
        &self,
        workspace: &str,
        date: NaiveDate,
        revision: &str,
        projection: &str,
    ) -> Result<()> {
        let mut conn = self.connect()?;
        let tx = conn.transaction()?;
        anyhow::ensure!(
            review_projection_on(&tx, workspace, date)? == projection,
            "Daily review projection changed; preview Apply again"
        );
        let latest:Option<(String,String)>=tx.query_row("SELECT revision_id,projection_hash FROM daily_revision_reviews WHERE workspace_id=?1 AND local_date=?2 ORDER BY reviewed_at DESC,rowid DESC LIMIT 1",params![workspace,date.to_string()],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        anyhow::ensure!(
            latest
                .as_ref()
                .is_some_and(|(id, hash)| id == revision && hash == projection),
            "another review is now selected; reload and check review status before confirming again"
        );
        tx.commit()?;
        Ok(())
    }

    pub fn daily_overview_facts(
        &self,
        workspace_id: &str,
        timezone: &str,
        dates: &[NaiveDate],
    ) -> Result<Vec<DailyOverviewFacts>> {
        anyhow::ensure!(
            !dates.is_empty() && dates.len() <= 90,
            "Daily overview requires between 1 and 90 dates"
        );
        let mut conn = self.connect()?;
        let transaction = conn.transaction()?;
        let mut facts = Vec::with_capacity(dates.len());
        for &local_date in dates {
            let day = transaction
                .query_row(
                    "SELECT workspace_id, local_date, timezone, start_utc, end_utc, destination_path, template_revision, block_id, generation_status, review_status, freshness, current_revision_id, created_at, updated_at FROM daily_days WHERE workspace_id = ?1 AND local_date = ?2",
                    params![workspace_id, local_date.to_string()],
                    daily_day_from_row,
                )
                .optional()?;
            let resolved = match day.as_ref() {
                Some(day) => (day.start_utc, day.end_utc),
                None => {
                    let day = resolve_day(local_date, timezone)?;
                    (day.start_utc, day.end_utc)
                }
            };
            // Agent reports only: owner notes are counted as manual entries.
            let event_count = transaction.query_row(
                "SELECT COUNT(*) FROM log_events WHERE timestamp >= ?1 AND timestamp < ?2 AND source != ?3",
                params![resolved.0.to_rfc3339(), resolved.1.to_rfc3339(), MANUAL_SOURCE],
                |row| row.get(0),
            )?;
            let manual_ids = manual_entries_on(&transaction, workspace_id, local_date)?
                .into_iter()
                .map(|entry| entry.id)
                .collect::<Vec<String>>();
            let revision = match day
                .as_ref()
                .and_then(|day| day.current_revision_id.as_deref())
            {
                Some(revision_id) => transaction
                    .query_row(
                        "SELECT id, workspace_id, local_date, snapshot_id, revision_number, origin, content_json, content_hash, created_at FROM proposal_revisions WHERE id = ?1",
                        params![revision_id],
                        proposal_revision_from_row,
                    )
                    .optional()?,
                None => None,
            };
            let stored_manual_ids = match revision.as_ref() {
                Some(revision) if revision.origin != "advanced_markdown" => {
                    serde_json::from_value::<DailyRevisionContent>(revision.content.clone())
                        .context("stored Daily revision is invalid")?
                        .manual_entry_ids
                }
                _ => Vec::new(),
            };
            let manual_entries_changed = revision.is_some() && stored_manual_ids != manual_ids;
            let (new_evidence_count, expired_evidence_count) = match revision.as_ref() {
                Some(revision) => {
                    // Must match the Daily day view exactly: it loads the first
                    // DAILY_EVIDENCE_LIMIT events of the window, then removes owner
                    // notes (tracked as manual entries, never snapshot evidence).
                    let new_count = transaction.query_row(
                        r#"SELECT COUNT(*) FROM (
                               SELECT id, source FROM log_events
                               WHERE timestamp >= ?1 AND timestamp < ?2
                               ORDER BY timestamp ASC, received_at ASC
                               LIMIT ?7
                           ) AS event
                           WHERE event.source != ?8
                             AND NOT EXISTS (
                                 SELECT 1 FROM evidence_snapshot_events AS evidence
                                 WHERE evidence.snapshot_id = ?3 AND evidence.event_id = event.id
                             )
                             AND NOT EXISTS (
                                 SELECT 1 FROM daily_evidence_deferrals AS deferral
                                 WHERE deferral.workspace_id = ?4
                                   AND deferral.local_date = ?5
                                   AND deferral.revision_id = ?6
                                   AND deferral.event_id = event.id
                                   AND deferral.reopened_at IS NULL
                             )"#,
                        params![
                            resolved.0.to_rfc3339(),
                            resolved.1.to_rfc3339(),
                            revision.snapshot_id.as_deref().unwrap_or(""),
                            workspace_id,
                            local_date.to_string(),
                            revision.id,
                            DAILY_EVIDENCE_LIMIT as i64,
                            MANUAL_SOURCE,
                        ],
                        |row| row.get(0),
                    )?;
                    let expired_count = match revision.snapshot_id.as_deref() {
                        Some(snapshot_id) => transaction.query_row(
                            "SELECT COUNT(*) FROM evidence_snapshot_events WHERE snapshot_id = ?1 AND live_event_id IS NULL",
                            params![snapshot_id],
                            |row| row.get(0),
                        )?,
                        None => 0,
                    };
                    (new_count, expired_count)
                }
                None => (0, 0),
            };
            let apply_operation = match revision.as_ref() {
                Some(revision) => transaction
                    .query_row(
                        r#"SELECT id, workspace_id, local_date, revision_id,
                                  revision_content_hash, destination_path,
                                  expected_old_block_hash, intended_new_block_hash,
                                  recovery_payload, recovery_path, state, failure_reason,
                                  created_at, updated_at, expected_target_exists,
                                  expected_original_content_hash, intended_updated_content_hash,
                                  temporary_name
                           FROM apply_operations
                           WHERE workspace_id = ?1 AND local_date = ?2 AND revision_id = ?3
                           ORDER BY (COALESCE(failure_reason,'') LIKE '%; superseded by explicitly confirmed Apply %') ASC, updated_at DESC, created_at DESC, id DESC LIMIT 1"#,
                        params![workspace_id, local_date.to_string(), revision.id],
                        apply_operation_from_row,
                    )
                    .optional()?,
                None => None,
            };
            let schedule_run = transaction
                .query_row(
                    "SELECT workspace_id, local_date, state, attempts, scheduled_at, timezone, settings_revision, next_attempt_at, claim_token, lease_expires_at, claimed_at, completed_at, last_error, updated_at FROM daily_schedule_runs WHERE workspace_id = ?1 AND local_date = ?2",
                    params![workspace_id, local_date.to_string()],
                    daily_schedule_run_from_row,
                )
                .optional()?;
            facts.push(DailyOverviewFacts {
                local_date,
                day,
                revision,
                apply_operation,
                schedule_run,
                event_count,
                manual_entry_count: manual_ids.len() as u64,
                manual_entries_changed,
                new_evidence_count,
                expired_evidence_count,
            });
        }
        transaction.commit()?;
        Ok(facts)
    }

    pub fn daily_automation_settings(&self, workspace_id: &str) -> Result<DailyAutomationSettings> {
        let stored = self
            .connect()?
            .query_row(
                "SELECT workspace_id, enabled, generation_time, catch_up_days, raw_retention_days, audit_retention_days, recovery_retention_days, updated_at FROM daily_automation_settings WHERE workspace_id = ?1",
                params![workspace_id],
                daily_automation_settings_from_row,
            )
            .optional()?;
        Ok(stored.unwrap_or_else(|| DailyAutomationSettings {
            workspace_id: workspace_id.to_owned(),
            enabled: false,
            generation_time: "00:15".to_owned(),
            catch_up_days: 7,
            raw_retention_days: 30,
            audit_retention_days: 30,
            recovery_retention_days: 30,
            updated_at: DateTime::<Utc>::UNIX_EPOCH,
        }))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn save_daily_automation_settings(
        &self,
        workspace_id: &str,
        enabled: bool,
        generation_time: &str,
        catch_up_days: u16,
        raw_retention_days: u16,
        audit_retention_days: u16,
        recovery_retention_days: u16,
        expected_updated_at: Option<DateTime<Utc>>,
    ) -> Result<DailyAutomationSettings> {
        NaiveTime::parse_from_str(generation_time, "%H:%M")
            .context("generation time must use HH:MM")?;
        anyhow::ensure!(
            (1..=90).contains(&catch_up_days),
            "catch-up days must be between 1 and 90"
        );
        for (name, value) in [
            ("raw retention", raw_retention_days),
            ("audit retention", audit_retention_days),
            ("recovery retention", recovery_retention_days),
        ] {
            anyhow::ensure!(
                (1..=3650).contains(&value),
                "{name} days must be between 1 and 3650"
            );
        }
        let active = self
            .active_workspace_profile()?
            .context("an active workspace profile is required")?;
        anyhow::ensure!(
            active.id == workspace_id,
            "automation settings must belong to the active workspace"
        );

        let now = Utc::now();
        let conn = self.connect()?;
        let existing: Option<String> = conn
            .query_row(
                "SELECT updated_at FROM daily_automation_settings WHERE workspace_id = ?1",
                params![workspace_id],
                |row| row.get(0),
            )
            .optional()?;
        match (existing.as_deref(), expected_updated_at) {
            (Some(current), Some(expected)) => anyhow::ensure!(
                parse_time(current)? == expected,
                "automation settings changed; reload and try again"
            ),
            (Some(_), None) => anyhow::bail!("expected automation settings revision is required"),
            (None, Some(_)) => anyhow::bail!("automation settings do not exist yet"),
            (None, None) => {}
        }
        conn.execute(
            r#"INSERT INTO daily_automation_settings
               (workspace_id, enabled, generation_time, catch_up_days, raw_retention_days,
                audit_retention_days, recovery_retention_days, updated_at)
               VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
               ON CONFLICT(workspace_id) DO UPDATE SET
                 enabled = excluded.enabled,
                 generation_time = excluded.generation_time,
                 catch_up_days = excluded.catch_up_days,
                 raw_retention_days = excluded.raw_retention_days,
                 audit_retention_days = excluded.audit_retention_days,
                 recovery_retention_days = excluded.recovery_retention_days,
                 updated_at = excluded.updated_at"#,
            params![
                workspace_id,
                enabled,
                generation_time,
                catch_up_days,
                raw_retention_days,
                audit_retention_days,
                recovery_retention_days,
                now.to_rfc3339(),
            ],
        )?;
        self.daily_automation_settings(workspace_id)
    }

    pub fn run_retention_maintenance(
        &self,
        settings: &DailyAutomationSettings,
        now: DateTime<Utc>,
    ) -> Result<RetentionReport> {
        anyhow::ensure!(
            settings.updated_at != DateTime::<Utc>::UNIX_EPOCH,
            "retention policy must be explicitly saved before cleanup"
        );
        let raw_cutoff = now - Duration::days(i64::from(settings.raw_retention_days));
        let audit_cutoff = now - Duration::days(i64::from(settings.audit_retention_days));
        let recovery_cutoff = now - Duration::days(i64::from(settings.recovery_retention_days));
        let mut conn = self.connect()?;
        let transaction = conn.transaction()?;
        let raw_events_deleted = transaction.execute(
            "DELETE FROM log_events WHERE received_at < ?1",
            params![raw_cutoff.to_rfc3339()],
        )? as u64;
        let sessions_deleted = transaction.execute(
            r#"DELETE FROM dashboard_sessions
               WHERE absolute_expires_at < ?1
                  OR (revoked_at IS NOT NULL AND revoked_at < ?1)"#,
            params![audit_cutoff.to_rfc3339()],
        )? as u64;
        let schedule_runs_deleted = transaction.execute(
            r#"DELETE FROM daily_schedule_runs
               WHERE updated_at < ?1
                 AND state IN ('completed', 'dismissed', 'failed')"#,
            params![audit_cutoff.to_rfc3339()],
        )? as u64;
        let reopened_dismissals_deleted = transaction.execute(
            "DELETE FROM daily_dismissals WHERE reopened_at IS NOT NULL AND reopened_at < ?1",
            params![audit_cutoff.to_rfc3339()],
        )? as u64;
        let reopened_deferrals_deleted = transaction.execute(
            "DELETE FROM daily_evidence_deferrals WHERE reopened_at IS NOT NULL AND reopened_at < ?1",
            params![audit_cutoff.to_rfc3339()],
        )? as u64;
        let finalized_recovery_scrubbed = transaction.execute(
            r#"UPDATE apply_operations
               SET recovery_payload = X'', recovery_path = NULL, temporary_name = ''
               WHERE state = 'finalized'
                 AND updated_at < ?1
                 AND (length(recovery_payload) > 0
                      OR recovery_path IS NOT NULL
                      OR temporary_name != '')"#,
            params![recovery_cutoff.to_rfc3339()],
        )? as u64;
        let stale_revisions_deleted = transaction.execute(
            r#"DELETE FROM proposal_revisions
               WHERE created_at < ?1
                 AND NOT EXISTS (
                     SELECT 1 FROM daily_days
                     WHERE daily_days.current_revision_id = proposal_revisions.id
                 )
                 AND NOT EXISTS (
                     SELECT 1 FROM apply_operations
                     WHERE apply_operations.revision_id = proposal_revisions.id
                 )
                 AND NOT EXISTS (
                     SELECT 1 FROM daily_dismissals
                     WHERE daily_dismissals.revision_id = proposal_revisions.id
                 )
                 AND NOT EXISTS (SELECT 1 FROM daily_revision_reviews WHERE revision_id = proposal_revisions.id
                 )
                 AND NOT EXISTS (
                     SELECT 1 FROM context_comparisons
                     WHERE context_comparisons.source_revision_id = proposal_revisions.id
                        OR context_comparisons.promoted_revision_id = proposal_revisions.id
                 )"#,
            params![audit_cutoff.to_rfc3339()],
        )? as u64;
        let orphan_snapshots_deleted: u64 = transaction.query_row(
            r#"SELECT COUNT(*) FROM evidence_snapshots
               WHERE created_at < ?1
                 AND NOT EXISTS (
                     SELECT 1 FROM proposal_revisions
                     WHERE proposal_revisions.snapshot_id = evidence_snapshots.id
                 )"#,
            params![audit_cutoff.to_rfc3339()],
            |row| row.get(0),
        )?;
        transaction.execute(
            r#"DELETE FROM evidence_snapshot_events
               WHERE snapshot_id IN (
                   SELECT id FROM evidence_snapshots
                   WHERE created_at < ?1
                     AND NOT EXISTS (
                         SELECT 1 FROM proposal_revisions
                         WHERE proposal_revisions.snapshot_id = evidence_snapshots.id
                     )
               )"#,
            params![audit_cutoff.to_rfc3339()],
        )?;
        transaction.execute(
            r#"DELETE FROM evidence_snapshots
               WHERE created_at < ?1
                 AND NOT EXISTS (
                     SELECT 1 FROM proposal_revisions
                     WHERE proposal_revisions.snapshot_id = evidence_snapshots.id
                 )"#,
            params![audit_cutoff.to_rfc3339()],
        )?;
        let orphan_context_snapshots_deleted = transaction.execute(
            r#"DELETE FROM context_snapshots
               WHERE created_at < ?1
                 AND NOT EXISTS (
                     SELECT 1 FROM proposal_context_snapshots
                     WHERE proposal_context_snapshots.context_snapshot_id = context_snapshots.id
                 )"#,
            params![audit_cutoff.to_rfc3339()],
        )? as u64;
        let imported_artifacts_deleted = transaction.execute(
            r#"DELETE FROM legacy_migration_artifacts
               WHERE parse_status = 'valid'
                 AND created_at < ?1
                 AND EXISTS (
                     SELECT 1 FROM migration_journal
                     WHERE migration_journal.operation_id = legacy_migration_artifacts.operation_id
                       AND migration_journal.status = 'completed'
                 )"#,
            params![audit_cutoff.to_rfc3339()],
        )? as u64;
        transaction.commit()?;
        Ok(RetentionReport {
            raw_events_deleted,
            sessions_deleted,
            schedule_runs_deleted,
            reopened_dismissals_deleted,
            stale_revisions_deleted,
            orphan_snapshots_deleted,
            orphan_context_snapshots_deleted,
            finalized_recovery_scrubbed,
            imported_artifacts_deleted,
            reopened_deferrals_deleted,
        })
    }

    pub fn enqueue_daily_schedule_run(
        &self,
        workspace_id: &str,
        local_date: NaiveDate,
        due_at: DateTime<Utc>,
        timezone: &str,
        settings_revision: &str,
    ) -> Result<DailyScheduleRun> {
        anyhow::ensure!(!timezone.trim().is_empty(), "schedule timezone is required");
        anyhow::ensure!(
            !settings_revision.trim().is_empty(),
            "schedule settings revision is required"
        );
        let now = Utc::now().to_rfc3339();
        self.connect()?.execute(
            r#"INSERT INTO daily_schedule_runs
               (workspace_id, local_date, state, attempts, next_attempt_at, updated_at,
                scheduled_at, timezone, settings_revision)
               VALUES (?1, ?2, 'pending', 0, ?3, ?4, ?3, ?5, ?6)
               ON CONFLICT(workspace_id, local_date) DO NOTHING"#,
            params![
                workspace_id,
                local_date.to_string(),
                due_at.to_rfc3339(),
                now,
                timezone,
                settings_revision,
            ],
        )?;
        self.daily_schedule_run(workspace_id, local_date)?
            .context("schedule run missing after enqueue")
    }

    pub fn claim_daily_schedule_run(
        &self,
        workspace_id: &str,
        local_date: NaiveDate,
        now: DateTime<Utc>,
    ) -> Result<Option<DailyScheduleRun>> {
        let claim_token = format!("schedule_claim_{}", Uuid::new_v4().simple());
        let lease_expires_at = now + Duration::hours(2);
        let conn = self.connect()?;
        let changed = conn.execute(
            r#"UPDATE daily_schedule_runs
               SET state = 'claimed', attempts = attempts + 1, claimed_at = ?1,
                   claim_token = ?2, lease_expires_at = ?3, last_error = NULL, updated_at = ?1
               WHERE workspace_id = ?4 AND local_date = ?5
                 AND next_attempt_at <= ?1
                 AND attempts < 5
                 AND (state IN ('pending', 'failed')
                      OR (state = 'claimed' AND lease_expires_at <= ?1))"#,
            params![
                now.to_rfc3339(),
                claim_token,
                lease_expires_at.to_rfc3339(),
                workspace_id,
                local_date.to_string(),
            ],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        self.daily_schedule_run(workspace_id, local_date)
    }

    pub fn finish_daily_schedule_run(
        &self,
        workspace_id: &str,
        local_date: NaiveDate,
        claim_token: &str,
        error: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<DailyScheduleRun> {
        let (state, completed_at, next_attempt_at, last_error) = match error {
            None => ("completed", Some(now.to_rfc3339()), now.to_rfc3339(), None),
            Some(error) => {
                anyhow::ensure!(error.len() <= 2048, "schedule error is too large");
                let attempts = self
                    .daily_schedule_run(workspace_id, local_date)?
                    .context("schedule run is missing")?
                    .attempts;
                let delay_minutes = match attempts {
                    0 | 1 => 15,
                    2 => 60,
                    3 => 240,
                    _ => 720,
                };
                (
                    "failed",
                    None,
                    (now + Duration::minutes(delay_minutes)).to_rfc3339(),
                    Some(error),
                )
            }
        };
        let changed = self.connect()?.execute(
            r#"UPDATE daily_schedule_runs
               SET state = ?1, completed_at = ?2, next_attempt_at = ?3,
                   last_error = ?4, updated_at = ?5
               WHERE workspace_id = ?6 AND local_date = ?7 AND state = 'claimed'
                 AND claim_token = ?8"#,
            params![
                state,
                completed_at,
                next_attempt_at,
                last_error,
                now.to_rfc3339(),
                workspace_id,
                local_date.to_string(),
                claim_token,
            ],
        )?;
        anyhow::ensure!(changed == 1, "schedule run is not claimed");
        self.daily_schedule_run(workspace_id, local_date)?
            .context("schedule run missing after finish")
    }

    pub fn retry_failed_daily_schedule_runs(
        &self,
        workspace_id: &str,
        exact_error: &str,
        now: DateTime<Utc>,
    ) -> Result<u64> {
        anyhow::ensure!(!exact_error.is_empty(), "schedule error is required");
        let changed = self.connect()?.execute(
            r#"UPDATE daily_schedule_runs
               SET state = 'pending', attempts = 0, next_attempt_at = ?1,
                   claim_token = NULL, lease_expires_at = NULL, claimed_at = NULL,
                   completed_at = NULL, last_error = NULL, updated_at = ?1
               WHERE workspace_id = ?2 AND state = 'failed' AND last_error = ?3"#,
            params![now.to_rfc3339(), workspace_id, exact_error],
        )?;
        Ok(changed as u64)
    }

    /// Requeue failed preparation runs so a corrected model can process them again.
    pub fn retry_all_failed_daily_schedule_runs(
        &self,
        workspace_id: &str,
        now: DateTime<Utc>,
    ) -> Result<u64> {
        let changed = self.connect()?.execute(
            r#"UPDATE daily_schedule_runs
               SET state = 'pending', attempts = 0, next_attempt_at = ?1,
                   claim_token = NULL, lease_expires_at = NULL, claimed_at = NULL,
                   completed_at = NULL, last_error = NULL, updated_at = ?1
               WHERE workspace_id = ?2 AND state = 'failed'"#,
            params![now.to_rfc3339(), workspace_id],
        )?;
        Ok(changed as u64)
    }

    /// A claimed run cannot survive this single-process service restarting. Requeue
    /// those orphaned leases immediately so the dashboard does not remain stuck in
    /// "Generating" until the normal lease expires.
    pub fn recover_interrupted_daily_schedule_runs(&self, now: DateTime<Utc>) -> Result<u64> {
        let mut conn = self.connect()?;
        let transaction = conn.transaction()?;
        transaction.execute(
            r#"UPDATE daily_days
               SET generation_status = 'failed', updated_at = ?1
               WHERE generation_status IN ('queued', 'running')
                 AND EXISTS (
                   SELECT 1 FROM daily_schedule_runs run
                   WHERE run.workspace_id = daily_days.workspace_id
                     AND run.local_date = daily_days.local_date
                     AND run.state = 'claimed'
                 )"#,
            params![now.to_rfc3339()],
        )?;
        let changed = transaction.execute(
            r#"UPDATE daily_schedule_runs
               SET state = 'pending', attempts = 0, next_attempt_at = ?1,
                   claim_token = NULL, lease_expires_at = NULL, claimed_at = NULL,
                   completed_at = NULL, last_error = NULL, updated_at = ?1
               WHERE state = 'claimed'"#,
            params![now.to_rfc3339()],
        )?;
        transaction.commit()?;
        Ok(changed as u64)
    }

    pub fn daily_schedule_runs(
        &self,
        workspace_id: &str,
        limit: usize,
    ) -> Result<Vec<DailyScheduleRun>> {
        anyhow::ensure!(
            (1..=100).contains(&limit),
            "schedule run limit must be between 1 and 100"
        );
        let conn = self.connect()?;
        let mut statement = conn.prepare(
            "SELECT workspace_id, local_date, state, attempts, scheduled_at, timezone, settings_revision, next_attempt_at, claim_token, lease_expires_at, claimed_at, completed_at, last_error, updated_at FROM daily_schedule_runs WHERE workspace_id = ?1 ORDER BY local_date DESC LIMIT ?2",
        )?;
        let rows =
            statement.query_map(params![workspace_id, limit], daily_schedule_run_from_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    fn daily_schedule_run(
        &self,
        workspace_id: &str,
        local_date: NaiveDate,
    ) -> Result<Option<DailyScheduleRun>> {
        self.connect()?
            .query_row(
                "SELECT workspace_id, local_date, state, attempts, scheduled_at, timezone, settings_revision, next_attempt_at, claim_token, lease_expires_at, claimed_at, completed_at, last_error, updated_at FROM daily_schedule_runs WHERE workspace_id = ?1 AND local_date = ?2",
                params![workspace_id, local_date.to_string()],
                daily_schedule_run_from_row,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn ensure_daily_day(
        &self,
        local_date: NaiveDate,
        destination_path: &str,
        template_revision: Option<&str>,
    ) -> Result<DailyDay> {
        let profile = self
            .active_workspace_profile()?
            .context("an active workspace profile is required")?;
        validate_relative_path(destination_path)?;
        let resolved = resolve_day(local_date, &profile.timezone)?;
        let block_id = format!(
            "day_{}",
            &digest(format!("{}:{local_date}", profile.id).as_bytes())[..24]
        );
        let now = Utc::now().to_rfc3339();
        let conn = self.connect()?;
        conn.execute(
            r#"INSERT INTO daily_days
                (workspace_id, local_date, timezone, start_utc, end_utc,
                 destination_path, template_revision, block_id, generation_status,
                 review_status, freshness, created_at, updated_at)
               VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
                       'none', 'unresolved', 'current', ?9, ?9)
               ON CONFLICT(workspace_id, local_date) DO NOTHING"#,
            params![
                profile.id,
                local_date.to_string(),
                resolved.timezone,
                resolved.start_utc.to_rfc3339(),
                resolved.end_utc.to_rfc3339(),
                destination_path,
                template_revision,
                block_id,
                now
            ],
        )?;
        self.daily_day(&profile.id, local_date)?
            .context("daily day missing after creation")
    }

    pub fn daily_day(&self, workspace_id: &str, local_date: NaiveDate) -> Result<Option<DailyDay>> {
        let conn = self.connect()?;
        conn.query_row(
            "SELECT workspace_id, local_date, timezone, start_utc, end_utc, destination_path, template_revision, block_id, generation_status, review_status, freshness, current_revision_id, created_at, updated_at FROM daily_days WHERE workspace_id = ?1 AND local_date = ?2",
            params![workspace_id, local_date.to_string()],
            daily_day_from_row,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn freeze_daily_template(
        &self,
        workspace_id: &str,
        local_date: NaiveDate,
        template: Option<(&str, &[u8])>,
    ) -> Result<DailyDay> {
        let (desired_revision, template_path, template_content) = match template {
            Some((path, content)) => {
                validate_relative_path(path)?;
                anyhow::ensure!(
                    content.len() <= 4 * 1024 * 1024,
                    "daily template exceeds the 4 MiB limit"
                );
                std::str::from_utf8(content).context("daily template must be valid UTF-8")?;
                (digest(content), Some(path), Some(content))
            }
            None => ("none".to_owned(), None, None),
        };
        let mut conn = self.connect()?;
        // Reserve the writer before reading: a deferred read-to-write upgrade in
        // WAL mode can fail immediately instead of honoring the busy timeout.
        let transaction =
            conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let current: Option<String> = transaction
            .query_row(
                "SELECT template_revision FROM daily_days WHERE workspace_id = ?1 AND local_date = ?2",
                params![workspace_id, local_date.to_string()],
                |row| row.get(0),
            )
            .optional()?
            .context("daily day does not exist")?;
        if let Some(current) = current {
            anyhow::ensure!(
                current == desired_revision,
                "daily template choice is already frozen to a different revision"
            );
        } else {
            transaction.execute(
                "UPDATE daily_days SET template_revision = ?1 WHERE workspace_id = ?2 AND local_date = ?3 AND template_revision IS NULL",
                params![desired_revision, workspace_id, local_date.to_string()],
            )?;
        }
        match (template_path, template_content) {
            (Some(path), Some(content)) => {
                let now = Utc::now().to_rfc3339();
                transaction.execute(
                    "INSERT OR IGNORE INTO daily_template_snapshots (workspace_id, local_date, template_path, content, content_hash, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![workspace_id, local_date.to_string(), path, content, desired_revision, now],
                )?;
                let stored: (String, Vec<u8>, String) = transaction.query_row(
                    "SELECT template_path, content, content_hash FROM daily_template_snapshots WHERE workspace_id = ?1 AND local_date = ?2",
                    params![workspace_id, local_date.to_string()],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )?;
                anyhow::ensure!(
                    stored.0 == path && stored.1 == content && stored.2 == desired_revision,
                    "daily template snapshot differs from the frozen revision"
                );
            }
            (None, None) => {
                let snapshot_exists: bool = transaction.query_row(
                    "SELECT EXISTS(SELECT 1 FROM daily_template_snapshots WHERE workspace_id = ?1 AND local_date = ?2)",
                    params![workspace_id, local_date.to_string()],
                    |row| row.get(0),
                )?;
                anyhow::ensure!(
                    !snapshot_exists,
                    "a template snapshot already exists for this day"
                );
            }
            _ => unreachable!(),
        }
        transaction.commit()?;
        self.daily_day(workspace_id, local_date)?
            .context("daily day missing after template freeze")
    }

    pub fn daily_template_snapshot(
        &self,
        workspace_id: &str,
        local_date: NaiveDate,
    ) -> Result<Option<DailyTemplateSnapshot>> {
        self.connect()?
            .query_row(
                "SELECT workspace_id, local_date, template_path, content, content_hash, created_at FROM daily_template_snapshots WHERE workspace_id = ?1 AND local_date = ?2",
                params![workspace_id, local_date.to_string()],
                |row| {
                    let date: String = row.get(1)?;
                    let created_at: String = row.get(5)?;
                    Ok(DailyTemplateSnapshot {
                        workspace_id: row.get(0)?,
                        local_date: parse_date(&date).map_err(|error| rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, error.into()))?,
                        template_path: row.get(2)?,
                        content: row.get(3)?,
                        content_hash: row.get(4)?,
                        created_at: parse_time(&created_at).map_err(|error| rusqlite::Error::FromSqlConversionFailure(5, rusqlite::types::Type::Text, error.into()))?,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn current_proposal_revision(
        &self,
        workspace_id: &str,
        local_date: NaiveDate,
    ) -> Result<Option<ProposalRevision>> {
        let Some(day) = self.daily_day(workspace_id, local_date)? else {
            return Ok(None);
        };
        let Some(revision_id) = day.current_revision_id else {
            return Ok(None);
        };
        self.proposal_revision(&revision_id)
    }

    pub fn set_daily_generation_status(
        &self,
        workspace_id: &str,
        local_date: NaiveDate,
        status: &str,
    ) -> Result<()> {
        anyhow::ensure!(
            matches!(status, "none" | "queued" | "running" | "ready" | "failed"),
            "invalid daily generation status"
        );
        let changed = self.connect()?.execute(
            "UPDATE daily_days SET generation_status = ?1, updated_at = ?2 WHERE workspace_id = ?3 AND local_date = ?4",
            params![status, Utc::now().to_rfc3339(), workspace_id, local_date.to_string()],
        )?;
        anyhow::ensure!(changed == 1, "daily day was not found");
        Ok(())
    }

    pub fn dismiss_daily_revision(
        &self,
        workspace_id: &str,
        local_date: NaiveDate,
        expected_revision_id: &str,
    ) -> Result<DailyDismissal> {
        let mut conn = self.connect()?;
        let transaction = conn.transaction()?;
        let (current_revision_id, review_status): (Option<String>, String) = transaction
            .query_row(
                "SELECT current_revision_id, review_status FROM daily_days WHERE workspace_id = ?1 AND local_date = ?2",
                params![workspace_id, local_date.to_string()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .context("daily day was not found")?;
        anyhow::ensure!(
            current_revision_id.as_deref() == Some(expected_revision_id),
            "current proposal revision changed"
        );
        anyhow::ensure!(
            review_status != "applied",
            "an applied Daily revision cannot be dismissed"
        );
        let content_hash: String = transaction.query_row(
            "SELECT content_hash FROM proposal_revisions WHERE id = ?1 AND workspace_id = ?2 AND local_date = ?3",
            params![expected_revision_id, workspace_id, local_date.to_string()],
            |row| row.get(0),
        )?;
        let now = Utc::now().to_rfc3339();
        transaction.execute(
            r#"INSERT INTO daily_dismissals
               (workspace_id, local_date, revision_id, revision_content_hash, dismissed_at, reopened_at)
               VALUES (?1, ?2, ?3, ?4, ?5, NULL)
               ON CONFLICT(revision_id) DO UPDATE SET
                 dismissed_at = excluded.dismissed_at, reopened_at = NULL"#,
            params![
                workspace_id,
                local_date.to_string(),
                expected_revision_id,
                content_hash,
                now
            ],
        )?;
        transaction.execute(
            "UPDATE daily_days SET review_status = 'dismissed', updated_at = ?1 WHERE workspace_id = ?2 AND local_date = ?3 AND current_revision_id = ?4",
            params![now, workspace_id, local_date.to_string(), expected_revision_id],
        )?;
        transaction.commit()?;
        self.daily_dismissal(expected_revision_id)?
            .context("Daily dismissal missing after save")
    }

    pub fn reopen_daily_revision(
        &self,
        workspace_id: &str,
        local_date: NaiveDate,
        expected_revision_id: &str,
    ) -> Result<DailyDismissal> {
        let mut conn = self.connect()?;
        let transaction = conn.transaction()?;
        let current: (Option<String>, String) = transaction
            .query_row(
                "SELECT current_revision_id, review_status FROM daily_days WHERE workspace_id = ?1 AND local_date = ?2",
                params![workspace_id, local_date.to_string()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .context("daily day was not found")?;
        anyhow::ensure!(
            current.0.as_deref() == Some(expected_revision_id),
            "current proposal revision changed"
        );
        anyhow::ensure!(current.1 == "dismissed", "Daily revision is not dismissed");
        let now = Utc::now().to_rfc3339();
        let changed = transaction.execute(
            "UPDATE daily_dismissals SET reopened_at = ?1 WHERE revision_id = ?2 AND reopened_at IS NULL",
            params![now, expected_revision_id],
        )?;
        anyhow::ensure!(changed == 1, "active Daily dismissal was not found");
        transaction.execute(
            "UPDATE daily_days SET review_status = 'in_review', updated_at = ?1 WHERE workspace_id = ?2 AND local_date = ?3 AND current_revision_id = ?4",
            params![now, workspace_id, local_date.to_string(), expected_revision_id],
        )?;
        transaction.commit()?;
        self.daily_dismissal(expected_revision_id)?
            .context("Daily dismissal missing after reopen")
    }

    pub fn daily_dismissal(&self, revision_id: &str) -> Result<Option<DailyDismissal>> {
        self.connect()?
            .query_row(
                "SELECT workspace_id, local_date, revision_id, revision_content_hash, dismissed_at, reopened_at FROM daily_dismissals WHERE revision_id = ?1",
                params![revision_id],
                daily_dismissal_from_row,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn defer_daily_evidence(
        &self,
        workspace_id: &str,
        local_date: NaiveDate,
        expected_revision_id: &str,
        event_id: &str,
    ) -> Result<DailyEvidenceDeferral> {
        let day = self
            .daily_day(workspace_id, local_date)?
            .context("daily day was not found")?;
        let revision = self
            .current_proposal_revision(workspace_id, local_date)?
            .context("daily candidate was not found")?;
        anyhow::ensure!(
            revision.id == expected_revision_id,
            "current proposal revision changed"
        );
        if let Some(snapshot_id) = revision.snapshot_id.as_deref() {
            anyhow::ensure!(
                !self
                    .evidence_snapshot(snapshot_id)?
                    .context("current evidence snapshot is missing")?
                    .event_ids
                    .iter()
                    .any(|stored| stored == event_id),
                "snapshot evidence must be reviewed instead of deferred"
            );
        }
        let event = self
            .get_events_by_ids(&[event_id.to_owned()])?
            .into_iter()
            .next()
            .context("late evidence event does not exist")?;
        anyhow::ensure!(
            event.timestamp >= day.start_utc && event.timestamp < day.end_utc,
            "late evidence belongs to a different day"
        );
        let now = Utc::now().to_rfc3339();
        self.connect()?.execute(
            r#"INSERT INTO daily_evidence_deferrals
               (workspace_id, local_date, revision_id, event_id, live_event_id,
                event_digest, deferred_at, reopened_at)
               VALUES (?1, ?2, ?3, ?4, ?4, ?5, ?6, NULL)
               ON CONFLICT(revision_id, event_id) DO UPDATE SET
                 deferred_at = excluded.deferred_at, reopened_at = NULL"#,
            params![
                workspace_id,
                local_date.to_string(),
                expected_revision_id,
                event_id,
                evidence_event_digest(&event)?,
                now,
            ],
        )?;
        self.daily_evidence_deferral(expected_revision_id, event_id)?
            .context("late evidence deferral is missing")
    }

    pub fn reopen_deferred_daily_evidence(
        &self,
        workspace_id: &str,
        local_date: NaiveDate,
        expected_revision_id: &str,
        event_id: &str,
    ) -> Result<DailyEvidenceDeferral> {
        let current = self
            .current_proposal_revision(workspace_id, local_date)?
            .context("daily candidate was not found")?;
        anyhow::ensure!(
            current.id == expected_revision_id,
            "current proposal revision changed"
        );
        let changed = self.connect()?.execute(
            r#"UPDATE daily_evidence_deferrals
               SET reopened_at = ?1
               WHERE workspace_id = ?2 AND local_date = ?3
                 AND revision_id = ?4 AND event_id = ?5
                 AND reopened_at IS NULL"#,
            params![
                Utc::now().to_rfc3339(),
                workspace_id,
                local_date.to_string(),
                expected_revision_id,
                event_id,
            ],
        )?;
        anyhow::ensure!(changed == 1, "late evidence deferral is not active");
        self.daily_evidence_deferral(expected_revision_id, event_id)?
            .context("late evidence deferral is missing")
    }

    pub fn active_daily_evidence_deferrals(
        &self,
        workspace_id: &str,
        local_date: NaiveDate,
        revision_id: &str,
    ) -> Result<Vec<DailyEvidenceDeferral>> {
        let conn = self.connect()?;
        let mut statement = conn.prepare(
            r#"SELECT workspace_id, local_date, revision_id, event_id,
                      live_event_id IS NOT NULL, event_digest, deferred_at, reopened_at
               FROM daily_evidence_deferrals
               WHERE workspace_id = ?1 AND local_date = ?2
                 AND revision_id = ?3 AND reopened_at IS NULL
               ORDER BY deferred_at, event_id"#,
        )?;
        statement
            .query_map(
                params![workspace_id, local_date.to_string(), revision_id],
                daily_evidence_deferral_from_row,
            )?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    /// Skip several new updates at once: every one is skipped, or none is.
    /// Each must belong to the day, be outside the current snapshot and not
    /// be an owner note (notes are part of the summary, never "new activity").
    pub fn defer_daily_evidence_batch(
        &self,
        workspace_id: &str,
        local_date: NaiveDate,
        expected_revision_id: &str,
        event_ids: &[String],
    ) -> Result<usize> {
        anyhow::ensure!(!event_ids.is_empty(), "choose at least one update to skip");
        anyhow::ensure!(
            event_ids.len() <= DAILY_EVIDENCE_LIMIT,
            "too many updates in one request"
        );
        let day = self
            .daily_day(workspace_id, local_date)?
            .context("daily day was not found")?;
        let revision = self
            .current_proposal_revision(workspace_id, local_date)?
            .context("daily candidate was not found")?;
        anyhow::ensure!(
            revision.id == expected_revision_id,
            "current proposal revision changed"
        );
        let snapshot_ids: HashSet<String> = match revision.snapshot_id.as_deref() {
            Some(snapshot_id) => self
                .evidence_snapshot(snapshot_id)?
                .context("current evidence snapshot is missing")?
                .event_ids
                .into_iter()
                .collect(),
            None => HashSet::new(),
        };
        let unique: Vec<String> = event_ids
            .iter()
            .collect::<HashSet<_>>()
            .into_iter()
            .cloned()
            .collect();
        let events = self.get_events_by_ids(&unique)?;
        anyhow::ensure!(
            events.len() == unique.len(),
            "late evidence event does not exist"
        );
        let mut rows = Vec::with_capacity(events.len());
        for event in &events {
            anyhow::ensure!(
                event.source != MANUAL_SOURCE,
                "notes are part of the summary and cannot be skipped"
            );
            anyhow::ensure!(
                !snapshot_ids.contains(&event.id),
                "snapshot evidence must be reviewed instead of deferred"
            );
            anyhow::ensure!(
                event.timestamp >= day.start_utc && event.timestamp < day.end_utc,
                "late evidence belongs to a different day"
            );
            rows.push((event.id.clone(), evidence_event_digest(event)?));
        }
        let now = Utc::now().to_rfc3339();
        let mut conn = self.connect()?;
        let transaction = conn.transaction()?;
        let current: Option<String> = transaction
            .query_row(
                "SELECT current_revision_id FROM daily_days WHERE workspace_id = ?1 AND local_date = ?2",
                params![workspace_id, local_date.to_string()],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        anyhow::ensure!(
            current.as_deref() == Some(expected_revision_id),
            "current proposal revision changed"
        );
        for (event_id, digest) in &rows {
            transaction.execute(
                r#"INSERT INTO daily_evidence_deferrals
                   (workspace_id, local_date, revision_id, event_id, live_event_id,
                    event_digest, deferred_at, reopened_at)
                   VALUES (?1, ?2, ?3, ?4, ?4, ?5, ?6, NULL)
                   ON CONFLICT(revision_id, event_id) DO UPDATE SET
                     deferred_at = excluded.deferred_at, reopened_at = NULL"#,
                params![
                    workspace_id,
                    local_date.to_string(),
                    expected_revision_id,
                    event_id,
                    digest,
                    now,
                ],
            )?;
        }
        transaction.commit()?;
        Ok(rows.len())
    }

    /// Undo a batch skip: bring the listed updates back as new, all or none.
    pub fn reopen_deferred_daily_evidence_batch(
        &self,
        workspace_id: &str,
        local_date: NaiveDate,
        expected_revision_id: &str,
        event_ids: &[String],
    ) -> Result<usize> {
        anyhow::ensure!(!event_ids.is_empty(), "choose at least one update");
        let now = Utc::now().to_rfc3339();
        let mut conn = self.connect()?;
        let transaction = conn.transaction()?;
        let current: Option<String> = transaction
            .query_row(
                "SELECT current_revision_id FROM daily_days WHERE workspace_id = ?1 AND local_date = ?2",
                params![workspace_id, local_date.to_string()],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        anyhow::ensure!(
            current.as_deref() == Some(expected_revision_id),
            "current proposal revision changed"
        );
        let unique: HashSet<&String> = event_ids.iter().collect();
        let mut changed = 0;
        for event_id in &unique {
            changed += transaction.execute(
                r#"UPDATE daily_evidence_deferrals
                   SET reopened_at = ?1
                   WHERE workspace_id = ?2 AND local_date = ?3
                     AND revision_id = ?4 AND event_id = ?5
                     AND reopened_at IS NULL"#,
                params![
                    now,
                    workspace_id,
                    local_date.to_string(),
                    expected_revision_id,
                    event_id,
                ],
            )?;
        }
        anyhow::ensure!(
            changed == unique.len(),
            "late evidence deferral is not active"
        );
        transaction.commit()?;
        Ok(changed)
    }

    fn daily_evidence_deferral(
        &self,
        revision_id: &str,
        event_id: &str,
    ) -> Result<Option<DailyEvidenceDeferral>> {
        self.connect()?
            .query_row(
                r#"SELECT workspace_id, local_date, revision_id, event_id,
                          live_event_id IS NOT NULL, event_digest, deferred_at, reopened_at
                   FROM daily_evidence_deferrals
                   WHERE revision_id = ?1 AND event_id = ?2"#,
                params![revision_id, event_id],
                daily_evidence_deferral_from_row,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn create_manual_daily_entry(
        &self,
        workspace_id: &str,
        local_date: NaiveDate,
        text: &str,
        references: &[String],
    ) -> Result<ManualDailyEntry> {
        let text = text.trim();
        anyhow::ensure!(!text.is_empty(), "manual entry text is required");
        anyhow::ensure!(text.len() <= 16 * 1024, "manual entry is too large");
        anyhow::ensure!(
            references.len() <= 20,
            "manual entry has too many references"
        );
        anyhow::ensure!(
            references.iter().all(|reference| {
                let authority = reference
                    .strip_prefix("https://")
                    .or_else(|| reference.strip_prefix("http://"));
                reference.len() <= 2048
                    && !reference.chars().any(char::is_whitespace)
                    && authority.is_some_and(|value| !value.is_empty() && !value.starts_with('/'))
            }),
            "manual references must be absolute HTTP(S) URLs"
        );
        self.daily_day(workspace_id, local_date)?
            .context("daily day is required before a manual entry")?;
        let id = format!("manual_{}", Uuid::new_v4().simple());
        let now = Utc::now().to_rfc3339();
        let mut conn = self.connect()?;
        let transaction = conn.transaction()?;
        transaction.execute(
            "INSERT INTO manual_daily_entries (id, workspace_id, local_date, text, references_json, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
            params![
                id,
                workspace_id,
                local_date.to_string(),
                text,
                serde_json::to_string(references)?,
                now
            ],
        )?;
        transaction.execute(
            "UPDATE daily_days SET freshness = 'update_available', updated_at = ?1 WHERE workspace_id = ?2 AND local_date = ?3 AND current_revision_id IS NOT NULL",
            params![now, workspace_id, local_date.to_string()],
        )?;
        transaction.commit()?;
        self.manual_daily_entry(&id)?
            .context("manual entry missing after creation")
    }

    /// The owner's notes for a day: older Daily notes first, then notes typed
    /// in with quick add (`owner/manual` events), so the draft can include both.
    pub fn manual_daily_entries(
        &self,
        workspace_id: &str,
        local_date: NaiveDate,
    ) -> Result<Vec<ManualDailyEntry>> {
        manual_entries_on(&self.connect()?, workspace_id, local_date)
    }

    fn manual_daily_entry(&self, id: &str) -> Result<Option<ManualDailyEntry>> {
        self.connect()?
            .query_row(
                "SELECT id, workspace_id, local_date, text, references_json, created_at, updated_at FROM manual_daily_entries WHERE id = ?1 AND deleted_at IS NULL",
                params![id],
                manual_entry_from_row,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn delete_manual_daily_entry(
        &self,
        workspace_id: &str,
        local_date: NaiveDate,
        id: &str,
    ) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let mut conn = self.connect()?;
        let transaction = conn.transaction()?;
        let changed = transaction.execute(
            "UPDATE manual_daily_entries SET deleted_at = ?1, updated_at = ?1 WHERE id = ?2 AND workspace_id = ?3 AND local_date = ?4 AND deleted_at IS NULL",
            params![now, id, workspace_id, local_date.to_string()],
        )?;
        anyhow::ensure!(changed == 1, "manual entry was not found");
        transaction.execute(
            "UPDATE daily_days SET freshness = 'update_available', updated_at = ?1 WHERE workspace_id = ?2 AND local_date = ?3 AND current_revision_id IS NOT NULL",
            params![now, workspace_id, local_date.to_string()],
        )?;
        transaction.commit()?;
        Ok(())
    }

    pub fn day_has_expired_snapshot_evidence(
        &self,
        workspace_id: &str,
        local_date: NaiveDate,
    ) -> Result<bool> {
        self.connect()?.query_row("SELECT EXISTS(SELECT 1 FROM evidence_snapshot_events e JOIN evidence_snapshots s ON s.id=e.snapshot_id WHERE s.workspace_id=?1 AND s.local_date=?2 AND e.live_event_id IS NULL)", params![workspace_id, local_date.to_string()], |row| row.get(0)).map_err(Into::into)
    }

    pub fn create_evidence_snapshot(
        &self,
        workspace_id: &str,
        local_date: NaiveDate,
        event_ids: &[String],
    ) -> Result<EvidenceSnapshot> {
        anyhow::ensure!(!event_ids.is_empty(), "evidence snapshot cannot be empty");
        let unique = event_ids.iter().collect::<HashSet<_>>();
        anyhow::ensure!(
            unique.len() == event_ids.len(),
            "evidence IDs must be unique"
        );
        let day = self
            .daily_day(workspace_id, local_date)?
            .context("daily day is required before its evidence snapshot")?;
        let events = self.get_events_by_ids(event_ids)?;
        anyhow::ensure!(
            events.len() == event_ids.len(),
            "one or more evidence events do not exist"
        );
        anyhow::ensure!(
            events
                .iter()
                .all(|event| event.timestamp >= day.start_utc && event.timestamp < day.end_utc),
            "evidence event is outside the frozen daily boundary"
        );
        let by_id = events
            .into_iter()
            .map(|event| (event.id.clone(), event))
            .collect::<HashMap<_, _>>();
        let event_digests = event_ids
            .iter()
            .map(|id| {
                let event = by_id.get(id).context("evidence event missing")?;
                Ok((id.clone(), evidence_event_digest(event)?))
            })
            .collect::<Result<Vec<_>>>()?;
        let snapshot_digest = digest(&serde_json::to_vec(&event_digests)?);
        let mut conn = self.connect()?;
        let transaction =
            conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let existing = transaction
            .query_row(
                "SELECT id FROM evidence_snapshots WHERE workspace_id = ?1 AND local_date = ?2 AND snapshot_digest = ?3",
                params![workspace_id, local_date.to_string(), snapshot_digest],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        let id = existing.unwrap_or_else(|| format!("snapshot_{}", Uuid::new_v4().simple()));
        let now = Utc::now().to_rfc3339();
        transaction.execute(
            "INSERT OR IGNORE INTO evidence_snapshots (id, workspace_id, local_date, snapshot_digest, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, workspace_id, local_date.to_string(), snapshot_digest, now],
        )?;
        for (position, (event_id, event_digest)) in event_digests.iter().enumerate() {
            transaction.execute(
                "INSERT OR IGNORE INTO evidence_snapshot_events (snapshot_id, event_id, live_event_id, position, event_digest) VALUES (?1, ?2, ?2, ?3, ?4)",
                params![id, event_id, position as i64, event_digest],
            )?;
        }
        transaction.commit()?;
        self.evidence_snapshot(&id)?
            .context("evidence snapshot missing after creation")
    }

    pub fn create_proposal_revision(
        &self,
        workspace_id: &str,
        local_date: NaiveDate,
        snapshot_id: Option<&str>,
        origin: &str,
        content: &Value,
    ) -> Result<ProposalRevision> {
        self.create_proposal_revision_internal(
            workspace_id,
            local_date,
            snapshot_id,
            None,
            origin,
            content,
            None,
            None,
        )
    }

    pub fn create_proposal_revision_with_context(
        &self,
        workspace_id: &str,
        local_date: NaiveDate,
        snapshot_id: Option<&str>,
        context_snapshot_id: &str,
        origin: &str,
        content: &Value,
    ) -> Result<ProposalRevision> {
        self.create_proposal_revision_internal(
            workspace_id,
            local_date,
            snapshot_id,
            Some(context_snapshot_id),
            origin,
            content,
            None,
            None,
        )
    }

    pub fn create_proposal_revision_if_current(
        &self,
        workspace_id: &str,
        local_date: NaiveDate,
        snapshot_id: Option<&str>,
        origin: &str,
        content: &Value,
        expected_current_revision_id: &str,
    ) -> Result<ProposalRevision> {
        anyhow::ensure!(
            !expected_current_revision_id.trim().is_empty(),
            "expected current revision ID is required"
        );
        self.create_proposal_revision_internal(
            workspace_id,
            local_date,
            snapshot_id,
            None,
            origin,
            content,
            Some(Some(expected_current_revision_id)),
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_proposal_revision_if_current_with_context(
        &self,
        workspace_id: &str,
        local_date: NaiveDate,
        snapshot_id: Option<&str>,
        context_snapshot_id: &str,
        origin: &str,
        content: &Value,
        expected_current_revision_id: &str,
    ) -> Result<ProposalRevision> {
        anyhow::ensure!(
            !expected_current_revision_id.trim().is_empty(),
            "expected current revision ID is required"
        );
        self.create_proposal_revision_internal(
            workspace_id,
            local_date,
            snapshot_id,
            Some(context_snapshot_id),
            origin,
            content,
            Some(Some(expected_current_revision_id)),
            None,
        )
    }

    /// Publish only if the candidate has not changed while generation was in
    /// flight. None means the day must still have no candidate.
    #[allow(clippy::too_many_arguments)]
    pub fn create_generated_revision_if_current(
        &self,
        workspace_id: &str,
        local_date: NaiveDate,
        snapshot_id: Option<&str>,
        context_snapshot_id: Option<&str>,
        origin: &str,
        content: &Value,
        expected_current_revision_id: Option<&str>,
    ) -> Result<ProposalRevision> {
        self.create_proposal_revision_internal(
            workspace_id,
            local_date,
            snapshot_id,
            context_snapshot_id,
            origin,
            content,
            Some(expected_current_revision_id),
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_generated_revision_if_current_with_provenance(
        &self,
        workspace_id: &str,
        local_date: NaiveDate,
        snapshot_id: Option<&str>,
        context_snapshot_id: Option<&str>,
        origin: &str,
        content: &Value,
        expected_current_revision_id: Option<&str>,
        provenance: &Value,
    ) -> Result<ProposalRevision> {
        self.create_proposal_revision_internal(
            workspace_id,
            local_date,
            snapshot_id,
            context_snapshot_id,
            origin,
            content,
            Some(expected_current_revision_id),
            Some(provenance),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn create_proposal_revision_internal(
        &self,
        workspace_id: &str,
        local_date: NaiveDate,
        snapshot_id: Option<&str>,
        context_snapshot_id: Option<&str>,
        origin: &str,
        content: &Value,
        expected_current_revision_id: Option<Option<&str>>,
        generation_provenance: Option<&Value>,
    ) -> Result<ProposalRevision> {
        anyhow::ensure!(
            matches!(
                origin,
                "generated" | "structured_edit" | "manual" | "regenerated" | "advanced_markdown"
            ),
            "invalid proposal revision origin"
        );
        self.daily_day(workspace_id, local_date)?
            .context("daily day is required before a proposal revision")?;
        let snapshot = if let Some(snapshot_id) = snapshot_id {
            let snapshot = self
                .evidence_snapshot(snapshot_id)?
                .context("proposal evidence snapshot does not exist")?;
            anyhow::ensure!(
                snapshot.workspace_id == workspace_id && snapshot.local_date == local_date,
                "proposal evidence snapshot belongs to a different day"
            );
            Some(snapshot)
        } else {
            None
        };
        let context_snapshot = if let Some(context_snapshot_id) = context_snapshot_id {
            let context_snapshot = self
                .context_snapshot(context_snapshot_id)?
                .context("proposal Knowledge context snapshot does not exist")?;
            anyhow::ensure!(
                context_snapshot.workspace_id == workspace_id
                    && context_snapshot.local_date == local_date,
                "proposal Knowledge context snapshot belongs to a different day"
            );
            Some(context_snapshot)
        } else {
            None
        };
        if origin != "advanced_markdown" {
            let structured: DailyRevisionContent = serde_json::from_value(content.clone())
                .context("proposal revision does not match the structured daily schema")?;
            self.validate_daily_revision_content(
                workspace_id,
                local_date,
                origin,
                &structured,
                snapshot.as_ref(),
                context_snapshot.as_ref(),
            )?;
        }
        let content_json = serde_json::to_string(content)?;
        let content_hash = digest(content_json.as_bytes());
        let mut conn = self.connect()?;
        let transaction =
            conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if let Some(expected) = expected_current_revision_id {
            let current: Option<String> = transaction
                .query_row(
                    "SELECT current_revision_id FROM daily_days WHERE workspace_id = ?1 AND local_date = ?2",
                    params![workspace_id, local_date.to_string()],
                    |row| row.get(0),
                )
                .optional()?
                .flatten();
            anyhow::ensure!(
                current.as_deref() == expected,
                "current proposal revision changed"
            );
        }
        if origin == "structured_edit" {
            let current_content: Option<String> = transaction.query_row(
                "SELECT r.content_json FROM daily_days d JOIN proposal_revisions r ON r.id = d.current_revision_id WHERE d.workspace_id = ?1 AND d.local_date = ?2",
                params![workspace_id, local_date.to_string()], |row| row.get(0),
            ).optional()?;
            let history = |value: &Value| -> Result<
                std::collections::BTreeMap<String, Vec<crate::models::ReportedFact>>,
            > {
                let parsed: DailyRevisionContent = serde_json::from_value(value.clone())?;
                Ok(parsed
                    .workstreams
                    .into_iter()
                    .filter(|workstream| !workstream.reported_history.is_empty())
                    .map(|workstream| (workstream.id, workstream.reported_history))
                    .collect())
            };
            let previous = current_content
                .as_deref()
                .map(serde_json::from_str::<Value>)
                .transpose()?;
            let edited: DailyRevisionContent = serde_json::from_value(content.clone())?;
            // Elevated source bounds belong to immutable server-rendered facts.
            // Owners can keep them, or replace them with ordinary unmapped prose.
            let mapped_facts = |value: &DailyRevisionContent| {
                value
                    .workstreams
                    .iter()
                    .flat_map(|work| {
                        [
                            &work.outcome,
                            &work.decision,
                            &work.trade_off,
                            &work.validation,
                            &work.blocker,
                            &work.follow_up,
                        ]
                        .into_iter()
                        .flatten()
                    })
                    .cloned()
                    .collect::<Vec<_>>()
            };
            let previous_parsed = previous
                .as_ref()
                .map(|value| serde_json::from_value::<DailyRevisionContent>(value.clone()))
                .transpose()?;
            let previous_facts = previous_parsed
                .as_ref()
                .map(mapped_facts)
                .unwrap_or_default();
            anyhow::ensure!(
                mapped_facts(&edited)
                    .iter()
                    .all(|fact| fact.source_clauses.is_empty()
                        || fact.text.chars().count() <= 320
                        || previous_facts.contains(fact)),
                "extended source facts are read-only; retain the exact verified source map"
            );
            if edited.recap.is_some() {
                let previous: DailyRevisionContent = previous
                    .as_ref()
                    .context("Daily recap requires an existing structured candidate")
                    .and_then(|value| serde_json::from_value(value.clone()).map_err(Into::into))?;
                anyhow::ensure!(
                    edited.workstreams == previous.workstreams,
                    "Daily recap edits must retain the existing workstreams and source history"
                );
            }
            anyhow::ensure!(
                history(content)?
                    == previous
                        .as_ref()
                        .map(history)
                        .transpose()?
                        .unwrap_or_default(),
                "reported history is read-only; retain the verified source reports"
            );
        }
        let revision_number: u64 = transaction.query_row(
            "SELECT COALESCE(MAX(revision_number), 0) + 1 FROM proposal_revisions WHERE workspace_id = ?1 AND local_date = ?2",
            params![workspace_id, local_date.to_string()],
            |row| row.get(0),
        )?;
        let id = format!("revision_{}", Uuid::new_v4().simple());
        let now = Utc::now().to_rfc3339();
        transaction.execute(
            "INSERT INTO proposal_revisions (id, workspace_id, local_date, snapshot_id, revision_number, origin, content_json, content_hash, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![id, workspace_id, local_date.to_string(), snapshot_id, revision_number, origin, content_json, content_hash, now],
        )?;
        if let Some(provenance) = generation_provenance.filter(|value| !value.is_null()) {
            transaction.execute("INSERT INTO generation_provenance(kind,record_id,provenance_json) VALUES('revision',?1,?2)",params![id,serde_json::to_string(provenance)?])?;
        } else if matches!(origin, "structured_edit" | "manual" | "advanced_markdown") {
            transaction.execute("INSERT INTO generation_provenance(kind,record_id,provenance_json) SELECT 'revision',?1,p.provenance_json FROM generation_provenance p JOIN daily_days d ON d.current_revision_id=p.record_id WHERE p.kind='revision' AND d.workspace_id=?2 AND d.local_date=?3",params![id,workspace_id,local_date.to_string()])?;
        }
        if let Some(context_snapshot_id) = context_snapshot_id {
            transaction.execute(
                "INSERT INTO proposal_context_snapshots (revision_id, context_snapshot_id) VALUES (?1, ?2)",
                params![id, context_snapshot_id],
            )?;
        }
        transaction.execute(
            "UPDATE daily_days SET current_revision_id = ?1, generation_status = 'ready', review_status = 'in_review', freshness = 'current', updated_at = ?2 WHERE workspace_id = ?3 AND local_date = ?4",
            params![id, now, workspace_id, local_date.to_string()],
        )?;
        carry_skipped_evidence_forward(&transaction, workspace_id, local_date, &id)?;
        transaction.execute(
            r#"UPDATE daily_evidence_deferrals
               SET reopened_at = ?1
               WHERE workspace_id = ?2 AND local_date = ?3
                 AND revision_id != ?4 AND reopened_at IS NULL"#,
            params![now, workspace_id, local_date.to_string(), id],
        )?;
        // Read before committing: a retry must never repeat an already-committed
        // write merely because a separate follow-up read encountered contention.
        let revision = transaction.query_row(
            "SELECT id, workspace_id, local_date, snapshot_id, revision_number, origin, content_json, content_hash, created_at FROM proposal_revisions WHERE id = ?1",
            params![id], proposal_revision_from_row,
        )?;
        transaction.commit()?;
        Ok(revision)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_context_comparison(
        &self,
        workspace_id: &str,
        local_date: NaiveDate,
        source_revision_id: &str,
        context_content: &DailyRevisionContent,
        without_context_content: &DailyRevisionContent,
        model_fingerprint: &str,
        contract_fingerprint: &str,
    ) -> Result<ContextComparison> {
        self.create_context_comparison_with_provenance(
            workspace_id,
            local_date,
            source_revision_id,
            context_content,
            without_context_content,
            model_fingerprint,
            contract_fingerprint,
            &Value::Null,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_context_comparison_with_provenance(
        &self,
        workspace_id: &str,
        local_date: NaiveDate,
        source_revision_id: &str,
        context_content: &DailyRevisionContent,
        without_context_content: &DailyRevisionContent,
        model_fingerprint: &str,
        contract_fingerprint: &str,
        provenance: &Value,
    ) -> Result<ContextComparison> {
        validate_comparison_fingerprint(model_fingerprint, "model")?;
        validate_comparison_fingerprint(contract_fingerprint, "contract")?;
        let context_json = serde_json::to_string(context_content)?;
        let without_context_json = serde_json::to_string(without_context_content)?;
        let context_hash = digest(context_json.as_bytes());
        let without_context_hash = digest(without_context_json.as_bytes());

        if let Some(existing) = self.context_comparison_for_revision(source_revision_id)? {
            let conn = self.connect()?;
            ensure_context_comparison_inputs_match(
                &conn,
                &existing,
                &context_hash,
                &without_context_hash,
                model_fingerprint,
                contract_fingerprint,
            )?;
            return Ok(existing);
        }

        let source = self
            .proposal_revision(source_revision_id)?
            .context("context comparison source revision does not exist")?;
        anyhow::ensure!(
            source.workspace_id == workspace_id && source.local_date == local_date,
            "context comparison source revision belongs to a different day"
        );
        anyhow::ensure!(
            matches!(source.origin.as_str(), "generated" | "regenerated"),
            "context comparison requires an unedited generated source revision"
        );
        let snapshot_id = source
            .snapshot_id
            .as_deref()
            .context("context comparison source requires automated evidence")?;
        let snapshot = self
            .evidence_snapshot(snapshot_id)?
            .context("context comparison evidence snapshot does not exist")?;
        anyhow::ensure!(
            snapshot.workspace_id == workspace_id && snapshot.local_date == local_date,
            "context comparison evidence snapshot belongs to a different day"
        );
        let context_snapshot = self
            .proposal_context_snapshot(source_revision_id)?
            .context("context comparison source requires frozen Knowledge context")?;
        anyhow::ensure!(
            context_snapshot.workspace_id == workspace_id
                && context_snapshot.local_date == local_date,
            "context comparison Knowledge snapshot belongs to a different day"
        );
        self.validate_daily_revision_content(
            workspace_id,
            local_date,
            "regenerated",
            context_content,
            Some(&snapshot),
            Some(&context_snapshot),
        )?;
        self.validate_daily_revision_content(
            workspace_id,
            local_date,
            "regenerated",
            without_context_content,
            Some(&snapshot),
            None,
        )?;

        let comparison_id = format!("context_comparison_{}", Uuid::new_v4().simple());
        let assignment = Uuid::new_v4().as_bytes()[0] & 1;
        let (arm_a_json, arm_a_hash, arm_b_json, arm_b_hash, arm_a_kind) = if assignment == 0 {
            (
                context_json,
                context_hash,
                without_context_json,
                without_context_hash,
                "context",
            )
        } else {
            (
                without_context_json,
                without_context_hash,
                context_json,
                context_hash,
                "without_context",
            )
        };
        let now = Utc::now().to_rfc3339();
        let mut conn = self.connect()?;
        let transaction =
            conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let (current_revision_id, review_status, freshness): (Option<String>, String, String) = transaction
            .query_row(
                "SELECT current_revision_id, review_status, freshness FROM daily_days WHERE workspace_id = ?1 AND local_date = ?2",
                params![workspace_id, local_date.to_string()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
        anyhow::ensure!(
            current_revision_id.as_deref() == Some(source_revision_id),
            "context comparison source revision is not current"
        );
        anyhow::ensure!(
            review_status == "in_review" && freshness == "current",
            "context comparison source revision is not eligible for comparison"
        );
        transaction.execute(
            r#"INSERT OR IGNORE INTO context_comparisons
               (id, schema_version, workspace_id, local_date, source_revision_id,
                snapshot_id, context_snapshot_id, arm_a_content_json, arm_a_content_hash,
                arm_b_content_json, arm_b_content_hash, arm_a_kind, model_fingerprint,
                contract_fingerprint, state, created_at)
               VALUES (?1, 1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, 'open', ?14)"#,
            params![
                comparison_id,
                workspace_id,
                local_date.to_string(),
                source_revision_id,
                snapshot.id,
                context_snapshot.id,
                arm_a_json,
                arm_a_hash,
                arm_b_json,
                arm_b_hash,
                arm_a_kind,
                model_fingerprint,
                contract_fingerprint,
                now,
            ],
        )?;
        if !provenance.is_null() {
            transaction.execute("INSERT OR IGNORE INTO generation_provenance(kind,record_id,provenance_json) SELECT 'comparison',id,?1 FROM context_comparisons WHERE id=?2",params![serde_json::to_string(provenance)?,comparison_id])?;
        }
        transaction.commit()?;
        let comparison = self
            .context_comparison_for_revision(source_revision_id)?
            .context("context comparison missing after creation")?;
        let conn = self.connect()?;
        ensure_context_comparison_inputs_match(
            &conn,
            &comparison,
            &digest(serde_json::to_string(context_content)?.as_bytes()),
            &digest(serde_json::to_string(without_context_content)?.as_bytes()),
            model_fingerprint,
            contract_fingerprint,
        )?;
        Ok(comparison)
    }

    pub fn context_comparison_for_revision(
        &self,
        source_revision_id: &str,
    ) -> Result<Option<ContextComparison>> {
        self.connect()?
            .query_row(
                r#"SELECT id, schema_version, workspace_id, local_date, source_revision_id,
                          snapshot_id, context_snapshot_id, arm_a_content_json,
                          arm_b_content_json, arm_a_kind, model_fingerprint,
                          contract_fingerprint, state, selected_arm, usefulness,
                          less_editing, decision_note, promoted_revision_id, created_at, decided_at
                   FROM context_comparisons WHERE source_revision_id = ?1"#,
                params![source_revision_id],
                context_comparison_from_row,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn decide_context_comparison(
        &self,
        comparison_id: &str,
        expected_source_revision_id: &str,
        selected_arm: &str,
        usefulness: &str,
        less_editing: &str,
        note: Option<&str>,
    ) -> Result<ContextComparison> {
        anyhow::ensure!(
            matches!(selected_arm, "a" | "b"),
            "invalid selected comparison arm"
        );
        anyhow::ensure!(
            matches!(usefulness, "a" | "b" | "same" | "neither"),
            "invalid comparison usefulness preference"
        );
        anyhow::ensure!(
            matches!(less_editing, "a" | "b" | "same" | "neither"),
            "invalid comparison editing preference"
        );
        let note = note.map(str::trim).filter(|value| !value.is_empty());
        anyhow::ensure!(
            note.is_none_or(|value| value.len() <= 300),
            "context comparison note exceeds 300 bytes"
        );

        let mut conn = self.connect()?;
        let transaction =
            conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let stored = transaction
            .query_row(
                r#"SELECT workspace_id, local_date, source_revision_id, snapshot_id,
                          context_snapshot_id, arm_a_content_json, arm_a_content_hash,
                          arm_b_content_json, arm_b_content_hash, arm_a_kind, state
                   FROM context_comparisons WHERE id = ?1"#,
                params![comparison_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, String>(7)?,
                        row.get::<_, String>(8)?,
                        row.get::<_, String>(9)?,
                        row.get::<_, String>(10)?,
                    ))
                },
            )
            .optional()?
            .context("context comparison does not exist")?;
        let (
            workspace_id,
            local_date_text,
            source_revision_id,
            snapshot_id,
            context_snapshot_id,
            arm_a_json,
            arm_a_hash,
            arm_b_json,
            arm_b_hash,
            arm_a_kind,
            state,
        ) = stored;
        anyhow::ensure!(
            source_revision_id == expected_source_revision_id,
            "context comparison source revision changed"
        );
        anyhow::ensure!(state == "open", "context comparison is already decided");
        anyhow::ensure!(
            digest(arm_a_json.as_bytes()) == arm_a_hash
                && digest(arm_b_json.as_bytes()) == arm_b_hash,
            "context comparison arm integrity check failed"
        );
        let local_date = parse_date(&local_date_text)?;
        let source_binding: (String, String, String, Option<String>, Option<String>) = transaction
            .query_row(
                r#"SELECT proposal_revisions.origin, proposal_revisions.workspace_id,
                          proposal_revisions.local_date, proposal_revisions.snapshot_id,
                          proposal_context_snapshots.context_snapshot_id
                   FROM proposal_revisions
                   LEFT JOIN proposal_context_snapshots
                     ON proposal_context_snapshots.revision_id = proposal_revisions.id
                   WHERE proposal_revisions.id = ?1"#,
                params![expected_source_revision_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )?;
        anyhow::ensure!(
            matches!(source_binding.0.as_str(), "generated" | "regenerated")
                && source_binding.1 == workspace_id
                && source_binding.2 == local_date_text
                && source_binding.3.as_deref() == Some(snapshot_id.as_str())
                && source_binding.4.as_deref() == Some(context_snapshot_id.as_str()),
            "context comparison source binding is invalid"
        );
        let (selected_json, selected_hash, selected_kind) = if selected_arm == "a" {
            (&arm_a_json, &arm_a_hash, arm_a_kind.as_str())
        } else {
            (
                &arm_b_json,
                &arm_b_hash,
                if arm_a_kind == "context" {
                    "without_context"
                } else {
                    "context"
                },
            )
        };
        let selected_content: DailyRevisionContent = serde_json::from_str(selected_json)
            .context("stored context comparison arm is invalid")?;
        let snapshot = self
            .evidence_snapshot(&snapshot_id)?
            .context("context comparison evidence snapshot is missing")?;
        anyhow::ensure!(
            snapshot.workspace_id == workspace_id && snapshot.local_date == local_date,
            "context comparison evidence snapshot belongs to a different day"
        );
        let frozen_context = self
            .context_snapshot(&context_snapshot_id)?
            .context("context comparison Knowledge snapshot is missing")?;
        anyhow::ensure!(
            frozen_context.workspace_id == workspace_id && frozen_context.local_date == local_date,
            "context comparison Knowledge snapshot belongs to a different day"
        );
        let context_snapshot = if selected_kind == "context" {
            Some(&frozen_context)
        } else {
            None
        };
        self.validate_daily_revision_content(
            &workspace_id,
            local_date,
            "regenerated",
            &selected_content,
            Some(&snapshot),
            context_snapshot,
        )?;

        let (current_revision_id, review_status, freshness): (Option<String>, String, String) = transaction
            .query_row(
                "SELECT current_revision_id, review_status, freshness FROM daily_days WHERE workspace_id = ?1 AND local_date = ?2",
                params![workspace_id, local_date_text],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
        anyhow::ensure!(
            current_revision_id.as_deref() == Some(expected_source_revision_id),
            "current proposal revision changed"
        );
        anyhow::ensure!(
            review_status == "in_review" && freshness == "current",
            "context comparison source revision is no longer eligible"
        );
        let revision_number: u64 = transaction.query_row(
            "SELECT COALESCE(MAX(revision_number), 0) + 1 FROM proposal_revisions WHERE workspace_id = ?1 AND local_date = ?2",
            params![workspace_id, local_date_text],
            |row| row.get(0),
        )?;
        let promoted_revision_id = format!("revision_{}", Uuid::new_v4().simple());
        let now = Utc::now().to_rfc3339();
        transaction.execute(
            "INSERT INTO proposal_revisions (id, workspace_id, local_date, snapshot_id, revision_number, origin, content_json, content_hash, created_at) VALUES (?1, ?2, ?3, ?4, ?5, 'regenerated', ?6, ?7, ?8)",
            params![
                promoted_revision_id,
                workspace_id,
                local_date_text,
                snapshot_id,
                revision_number,
                selected_json,
                selected_hash,
                now,
            ],
        )?;
        transaction.execute("INSERT INTO generation_provenance(kind,record_id,provenance_json) SELECT 'revision',?1,provenance_json FROM generation_provenance WHERE kind='comparison' AND record_id=?2",params![promoted_revision_id,comparison_id])?;
        if selected_kind == "context" {
            transaction.execute(
                "INSERT INTO proposal_context_snapshots (revision_id, context_snapshot_id) VALUES (?1, ?2)",
                params![promoted_revision_id, context_snapshot_id],
            )?;
        }
        let changed = transaction.execute(
            r#"UPDATE daily_days
               SET current_revision_id = ?1, generation_status = 'ready',
                   review_status = 'in_review', freshness = 'current', updated_at = ?2
               WHERE workspace_id = ?3 AND local_date = ?4
                 AND current_revision_id = ?5 AND review_status = 'in_review'
                 AND freshness = 'current'"#,
            params![
                promoted_revision_id,
                now,
                workspace_id,
                local_date_text,
                expected_source_revision_id,
            ],
        )?;
        anyhow::ensure!(changed == 1, "current proposal revision changed");
        carry_skipped_evidence_forward(
            &transaction,
            &workspace_id,
            local_date,
            &promoted_revision_id,
        )?;
        transaction.execute(
            r#"UPDATE daily_evidence_deferrals SET reopened_at = ?1
               WHERE workspace_id = ?2 AND local_date = ?3
                 AND revision_id != ?4 AND reopened_at IS NULL"#,
            params![now, workspace_id, local_date_text, promoted_revision_id],
        )?;
        let decided = transaction.execute(
            r#"UPDATE context_comparisons
               SET state = 'decided', selected_arm = ?1, usefulness = ?2,
                   less_editing = ?3, decision_note = ?4,
                   promoted_revision_id = ?5, decided_at = ?6
               WHERE id = ?7 AND state = 'open' AND source_revision_id = ?8"#,
            params![
                selected_arm,
                usefulness,
                less_editing,
                note,
                promoted_revision_id,
                now,
                comparison_id,
                expected_source_revision_id,
            ],
        )?;
        anyhow::ensure!(decided == 1, "context comparison is already decided");
        transaction.commit()?;
        self.context_comparison_for_revision(expected_source_revision_id)?
            .context("decided context comparison is missing")
    }

    pub fn prepare_apply_operation(&self, input: &PrepareApplyOperation) -> Result<ApplyOperation> {
        self.prepare_apply_operation_with_review(input, None)
    }

    pub fn prepare_apply_operation_with_review(
        &self,
        input: &PrepareApplyOperation,
        review: Option<(&str, &str)>,
    ) -> Result<ApplyOperation> {
        self.prepare_apply_operation_with_review_and_conflict_resolution(input, review, false)
    }

    pub fn prepare_apply_operation_with_review_and_conflict_resolution(
        &self,
        input: &PrepareApplyOperation,
        review: Option<(&str, &str)>,
        allow_verified_conflict: bool,
    ) -> Result<ApplyOperation> {
        validate_apply_operation_input(input)?;
        let day = self
            .daily_day(&input.workspace_id, input.local_date)?
            .context("apply operation day does not exist")?;
        anyhow::ensure!(
            day.destination_path == input.destination_path,
            "apply destination differs from the frozen daily destination"
        );
        anyhow::ensure!(
            day.current_revision_id.as_deref() == Some(input.revision_id.as_str()),
            "apply revision is not the current daily revision"
        );
        let revision = self
            .proposal_revision(&input.revision_id)?
            .context("apply proposal revision does not exist")?;
        anyhow::ensure!(
            revision.workspace_id == input.workspace_id
                && revision.local_date == input.local_date
                && revision.content_hash == input.revision_content_hash,
            "apply revision identity or content hash does not match"
        );

        let now = Utc::now().to_rfc3339();
        let mut conn = self.connect()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if review.is_some() {
            let pending = {
                let mut stmt=tx.prepare("SELECT id,state,failure_reason,local_date FROM apply_operations WHERE workspace_id=?1 AND destination_path=?2 AND id!=?3 AND state IN ('prepared','writing','written','reconciliation_required')")?;
                stmt.query_map(
                    params![input.workspace_id, input.destination_path, input.id],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, Option<String>>(2)?,
                            r.get::<_, String>(3)?,
                        ))
                    },
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?
            };
            for (id, state, reason, date) in pending {
                let verified =
                    format!("verified_conflict:{}", input.expected_original_content_hash);
                anyhow::ensure!(
                    allow_verified_conflict
                        && state == "reconciliation_required"
                        && reason.as_deref() == Some(verified.as_str())
                        && input.expected_target_exists
                        && date == input.local_date.to_string(),
                    "another Apply operation requires verification before a fresh preview can be confirmed"
                );
                tx.execute("UPDATE apply_operations SET state='failed',failure_reason=?1,updated_at=?2 WHERE id=?3 AND state='reconciliation_required'",params![format!("{verified}; superseded by explicitly confirmed Apply {}",input.id),now,id])?;
            }
        }
        tx.execute(
            r#"INSERT OR IGNORE INTO apply_operations
                (id, workspace_id, local_date, revision_id, revision_content_hash,
                 destination_path, expected_old_block_hash, intended_new_block_hash,
                 recovery_payload, recovery_path, state, failure_reason, created_at, updated_at,
                 expected_target_exists, expected_original_content_hash,
                 intended_updated_content_hash, temporary_name)
               VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10,
                       'prepared', NULL, ?11, ?11, ?12, ?13, ?14, ?15)"#,
            params![
                input.id,
                input.workspace_id,
                input.local_date.to_string(),
                input.revision_id,
                input.revision_content_hash,
                input.destination_path,
                input.expected_old_block_hash,
                input.intended_new_block_hash,
                input.recovery_payload,
                input.recovery_path,
                now,
                input.expected_target_exists,
                input.expected_original_content_hash,
                input.intended_updated_content_hash,
                input.temporary_name,
            ],
        )?;
        if let Some((projection, markdown)) = review {
            anyhow::ensure!(
                review_projection_on(&tx, &input.workspace_id, input.local_date)? == projection,
                "Daily review projection changed before Apply"
            );
            let new_count:i64=tx.query_row("SELECT count(*) FROM log_events e JOIN daily_days d ON d.workspace_id=?1 AND d.local_date=?2 WHERE e.timestamp>=d.start_utc AND e.timestamp<d.end_utc AND e.source!=?3 AND NOT EXISTS(SELECT 1 FROM evidence_snapshot_events s WHERE s.snapshot_id=?4 AND s.event_id=e.id) AND NOT EXISTS(SELECT 1 FROM daily_evidence_deferrals f WHERE f.workspace_id=?1 AND f.local_date=?2 AND f.revision_id=?5 AND f.event_id=e.id AND f.reopened_at IS NULL)",params![input.workspace_id,input.local_date.to_string(),MANUAL_SOURCE,revision.snapshot_id,input.revision_id],|r|r.get(0))?;
            anyhow::ensure!(
                new_count == 0,
                "new Daily evidence is available before Apply"
            );
            let frozen = review_content_on(
                &tx,
                &serde_json::to_string(&revision.content)?,
                revision.snapshot_id.as_deref(),
            )?;
            tx.execute("INSERT OR IGNORE INTO daily_apply_review_material(operation_id,projection_hash,preview_markdown,content_json) VALUES(?1,?2,?3,?4)",params![input.id,projection,markdown,frozen])?;
        }
        tx.commit()?;
        let operation = self
            .apply_operation(&input.id)?
            .context("apply operation missing after preparation")?;
        anyhow::ensure!(
            operation_matches_input(&operation, input),
            "apply operation ID already belongs to different immutable inputs"
        );
        Ok(operation)
    }

    pub fn apply_operation(&self, id: &str) -> Result<Option<ApplyOperation>> {
        self.connect()?
            .query_row(
                r#"SELECT id, workspace_id, local_date, revision_id,
                          revision_content_hash, destination_path,
                          expected_old_block_hash, intended_new_block_hash,
                          recovery_payload, recovery_path, state, failure_reason,
                          created_at, updated_at, expected_target_exists,
                          expected_original_content_hash, intended_updated_content_hash,
                          temporary_name
                   FROM apply_operations WHERE id = ?1"#,
                params![id],
                apply_operation_from_row,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn latest_apply_operation(
        &self,
        workspace_id: &str,
        local_date: NaiveDate,
    ) -> Result<Option<ApplyOperation>> {
        self.connect()?
            .query_row(
                r#"SELECT id, workspace_id, local_date, revision_id,
                          revision_content_hash, destination_path,
                          expected_old_block_hash, intended_new_block_hash,
                          recovery_payload, recovery_path, state, failure_reason,
                          created_at, updated_at, expected_target_exists,
                          expected_original_content_hash, intended_updated_content_hash,
                          temporary_name
                   FROM apply_operations
                   WHERE workspace_id = ?1 AND local_date = ?2
                   ORDER BY (COALESCE(failure_reason,'') LIKE '%; superseded by explicitly confirmed Apply %') ASC, updated_at DESC, created_at DESC, id DESC
                   LIMIT 1"#,
                params![workspace_id, local_date.to_string()],
                apply_operation_from_row,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn list_unfinished_apply_operations(&self, limit: usize) -> Result<Vec<ApplyOperation>> {
        self.list_apply_operations_by_states(
            &[
                "prepared",
                "writing",
                "written",
                "failed",
                "reconciliation_required",
            ],
            limit,
        )
    }

    pub fn list_recoverable_apply_operations(&self, limit: usize) -> Result<Vec<ApplyOperation>> {
        self.list_apply_operations_by_states(&["prepared", "writing", "written"], limit)
    }

    pub fn list_finalized_apply_operations(&self, limit: usize) -> Result<Vec<ApplyOperation>> {
        self.list_apply_operations_by_states(&["finalized"], limit)
    }

    fn list_apply_operations_by_states(
        &self,
        states: &[&str],
        limit: usize,
    ) -> Result<Vec<ApplyOperation>> {
        anyhow::ensure!(!states.is_empty(), "at least one Apply state is required");
        anyhow::ensure!(
            states.iter().all(|state| valid_apply_state(state)),
            "invalid Apply state filter"
        );
        let conn = self.connect()?;
        let placeholders = (1..=states.len())
            .map(|index| format!("?{index}"))
            .collect::<Vec<_>>()
            .join(", ");
        let limit_parameter = states.len() + 1;
        let sql = format!(
            r#"SELECT id, workspace_id, local_date, revision_id,
                      revision_content_hash, destination_path,
                      expected_old_block_hash, intended_new_block_hash,
                      recovery_payload, recovery_path, state, failure_reason,
                      created_at, updated_at, expected_target_exists,
                      expected_original_content_hash, intended_updated_content_hash,
                      temporary_name
               FROM apply_operations
               WHERE state IN ({placeholders})
               ORDER BY updated_at, created_at, id
               LIMIT ?{limit_parameter}"#
        );
        let mut statement = conn.prepare(&sql)?;
        let mut parameters = states
            .iter()
            .map(|state| state as &dyn rusqlite::ToSql)
            .collect::<Vec<_>>();
        let bounded_limit = limit.clamp(1, 500) as i64;
        parameters.push(&bounded_limit);
        statement
            .query_map(parameters.as_slice(), apply_operation_from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    pub fn transition_apply_operation(
        &self,
        id: &str,
        expected_state: &str,
        next_state: &str,
        reason: Option<&str>,
    ) -> Result<ApplyOperation> {
        anyhow::ensure!(
            valid_apply_state(expected_state) && valid_apply_state(next_state),
            "invalid apply operation state"
        );
        let reason = reason.map(str::trim).filter(|value| !value.is_empty());
        anyhow::ensure!(
            reason.is_none_or(|value| value.len() <= 4096),
            "apply transition reason is too large"
        );
        let needs_reason = matches!(next_state, "failed" | "reconciliation_required");
        anyhow::ensure!(
            needs_reason == reason.is_some(),
            "failed or reconciliation transitions require a reason; other transitions forbid one"
        );

        let current = self
            .apply_operation(id)?
            .context("apply operation does not exist")?;
        if current.state == next_state {
            anyhow::ensure!(
                current.failure_reason.as_deref() == reason,
                "idempotent transition reason differs from the stored reason"
            );
            return Ok(current);
        }
        anyhow::ensure!(
            current.state == expected_state,
            "apply operation state changed: expected {expected_state}, found {}",
            current.state
        );
        anyhow::ensure!(
            allowed_apply_transition(expected_state, next_state),
            "apply operation transition {expected_state} -> {next_state} is not allowed"
        );
        let now = Utc::now().to_rfc3339();
        let changed = self.connect()?.execute(
            "UPDATE apply_operations SET state = ?1, failure_reason = ?2, updated_at = ?3 WHERE id = ?4 AND state = ?5",
            params![next_state, reason, now, id, expected_state],
        )?;
        anyhow::ensure!(changed == 1, "apply operation state changed concurrently");
        self.apply_operation(id)?
            .context("apply operation missing after transition")
    }

    pub fn finalize_apply_operation(
        &self,
        id: &str,
        expected_revision_id: &str,
        expected_revision_content_hash: &str,
    ) -> Result<ApplyOperation> {
        let mut conn = self.connect()?;
        let transaction = conn.transaction()?;
        let operation = transaction
            .query_row(
                r#"SELECT id, workspace_id, local_date, revision_id,
                          revision_content_hash, destination_path,
                          expected_old_block_hash, intended_new_block_hash,
                          recovery_payload, recovery_path, state, failure_reason,
                          created_at, updated_at, expected_target_exists,
                          expected_original_content_hash, intended_updated_content_hash,
                          temporary_name
                   FROM apply_operations WHERE id = ?1"#,
                params![id],
                apply_operation_from_row,
            )
            .optional()?
            .context("apply operation does not exist")?;
        anyhow::ensure!(
            operation.revision_id == expected_revision_id
                && operation.revision_content_hash == expected_revision_content_hash,
            "apply finalization revision identity does not match"
        );
        if operation.state == "finalized" {
            return Ok(operation);
        }
        anyhow::ensure!(
            operation.state == "written",
            "only a written apply operation can be finalized"
        );

        let current_revision_id: Option<String> = transaction.query_row(
            "SELECT current_revision_id FROM daily_days WHERE workspace_id = ?1 AND local_date = ?2",
            params![operation.workspace_id, operation.local_date.to_string()],
            |row| row.get(0),
        )?;
        anyhow::ensure!(
            current_revision_id.as_deref() == Some(operation.revision_id.as_str()),
            "daily revision changed before apply finalization"
        );
        let (revision_hash, snapshot_id): (String, Option<String>) = transaction.query_row(
            "SELECT content_hash, snapshot_id FROM proposal_revisions WHERE id = ?1 AND workspace_id = ?2 AND local_date = ?3",
            params![
                operation.revision_id,
                operation.workspace_id,
                operation.local_date.to_string()
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        anyhow::ensure!(
            revision_hash == operation.revision_content_hash,
            "stored proposal revision content hash changed"
        );

        if let Some(snapshot_id) = snapshot_id {
            let now = Utc::now().to_rfc3339();
            transaction.execute(
                r#"INSERT INTO review_state (event_id, reviewed_at, reviewed_by, note)
                   SELECT live_event_id, ?1, ?2, ?3
                   FROM evidence_snapshot_events
                   WHERE snapshot_id = ?4
                     AND (disposition IS NULL OR disposition = 'include')
                     AND live_event_id IS NOT NULL
                   ON CONFLICT(event_id) DO UPDATE SET
                       reviewed_at = excluded.reviewed_at,
                       reviewed_by = excluded.reviewed_by,
                       note = excluded.note"#,
                params![
                    now,
                    format!("apply:{}", operation.id),
                    operation.destination_path,
                    snapshot_id
                ],
            )?;
        }

        let now = Utc::now().to_rfc3339();
        transaction.execute("INSERT OR IGNORE INTO daily_revision_reviews(revision_id,workspace_id,local_date,content_hash,projection_hash,preview_markdown,content_json,reviewed_at) SELECT ?1,?2,?3,?4,projection_hash,preview_markdown,content_json,?5 FROM daily_apply_review_material WHERE operation_id=?6 ON CONFLICT(revision_id,projection_hash) DO UPDATE SET reviewed_at=excluded.reviewed_at WHERE (SELECT projection_hash FROM daily_revision_reviews WHERE workspace_id=?2 AND local_date=?3 ORDER BY reviewed_at DESC,rowid DESC LIMIT 1)!=excluded.projection_hash",params![operation.revision_id,operation.workspace_id,operation.local_date.to_string(),operation.revision_content_hash,now,operation.id])?;
        let day_changed = transaction.execute(
            "UPDATE daily_days SET review_status = 'applied', freshness = 'current', updated_at = ?1 WHERE workspace_id = ?2 AND local_date = ?3 AND current_revision_id = ?4",
            params![
                now,
                operation.workspace_id,
                operation.local_date.to_string(),
                operation.revision_id
            ],
        )?;
        anyhow::ensure!(
            day_changed == 1,
            "daily revision changed during finalization"
        );
        let operation_changed = transaction.execute(
            "UPDATE apply_operations SET state = 'finalized', failure_reason = NULL, updated_at = ?1 WHERE id = ?2 AND state = 'written'",
            params![now, operation.id],
        )?;
        anyhow::ensure!(
            operation_changed == 1,
            "apply operation state changed during finalization"
        );
        transaction.commit()?;
        let finalized = self
            .apply_operation(id)?
            .context("apply operation missing after finalization")?;
        debug_assert_eq!(finalized.state, "finalized");
        Ok(finalized)
    }

    pub fn decide_snapshot_evidence(
        &self,
        snapshot_id: &str,
        event_id: &str,
        disposition: &str,
        related_event_id: Option<&str>,
        actor: &str,
        reason: Option<&str>,
    ) -> Result<()> {
        anyhow::ensure!(
            matches!(
                disposition,
                "include" | "omit" | "duplicate_of" | "superseded_by"
            ),
            "invalid evidence disposition"
        );
        anyhow::ensure!(!actor.trim().is_empty(), "decision actor is required");
        anyhow::ensure!(
            reason.is_none_or(|value| value.len() <= 2048),
            "decision reason is too large"
        );
        anyhow::ensure!(
            matches!(disposition, "include" | "omit") || related_event_id.is_some(),
            "related evidence is required for duplicate or superseded decisions"
        );
        anyhow::ensure!(
            !matches!(disposition, "include" | "omit") || related_event_id.is_none(),
            "include or omit decisions cannot name related evidence"
        );
        anyhow::ensure!(
            related_event_id != Some(event_id),
            "evidence cannot refer to itself"
        );
        let conn = self.connect()?;
        if let Some(related_event_id) = related_event_id {
            let related_exists = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM evidence_snapshot_events WHERE snapshot_id = ?1 AND event_id = ?2)",
                params![snapshot_id, related_event_id],
                |row| row.get::<_, bool>(0),
            )?;
            anyhow::ensure!(related_exists, "related evidence is outside this snapshot");
        }
        let changed = conn.execute(
            "UPDATE evidence_snapshot_events SET disposition = ?1, related_event_id = ?2, decision_actor = ?3, decision_reason = ?4, decided_at = ?5 WHERE snapshot_id = ?6 AND event_id = ?7",
            params![disposition, related_event_id, actor, reason, Utc::now().to_rfc3339(), snapshot_id, event_id],
        )?;
        anyhow::ensure!(changed == 1, "snapshot evidence was not found");
        Ok(())
    }

    pub fn decide_snapshot_evidence_batch(
        &self,
        snapshot_id: &str,
        decisions: &[(String, String)],
        actor: &str,
    ) -> Result<()> {
        anyhow::ensure!(
            (1..=500).contains(&decisions.len()),
            "evidence decision batch must contain between 1 and 500 items"
        );
        anyhow::ensure!(!actor.trim().is_empty(), "decision actor is required");
        let mut event_ids = std::collections::HashSet::new();
        for (event_id, disposition) in decisions {
            anyhow::ensure!(!event_id.trim().is_empty(), "evidence event ID is required");
            anyhow::ensure!(
                event_ids.insert(event_id.as_str()),
                "evidence decision batch contains duplicate event IDs"
            );
            anyhow::ensure!(
                matches!(disposition.as_str(), "include" | "omit"),
                "bulk evidence decisions must be include or omit"
            );
        }

        let mut conn = self.connect()?;
        let transaction = conn.transaction()?;
        let decided_at = Utc::now().to_rfc3339();
        for (event_id, disposition) in decisions {
            let changed = transaction.execute(
                "UPDATE evidence_snapshot_events SET disposition = ?1, related_event_id = NULL, decision_actor = ?2, decision_reason = NULL, decided_at = ?3 WHERE snapshot_id = ?4 AND event_id = ?5",
                params![disposition, actor, decided_at, snapshot_id, event_id],
            )?;
            anyhow::ensure!(changed == 1, "snapshot evidence was not found");
        }
        transaction.commit()?;
        Ok(())
    }

    pub fn reopen_snapshot_evidence(&self, snapshot_id: &str, event_id: &str) -> Result<()> {
        let changed = self.connect()?.execute(
            "UPDATE evidence_snapshot_events SET disposition = NULL, related_event_id = NULL, decision_actor = NULL, decision_reason = NULL, decided_at = NULL WHERE snapshot_id = ?1 AND event_id = ?2",
            params![snapshot_id, event_id],
        )?;
        anyhow::ensure!(changed == 1, "snapshot evidence was not found");
        Ok(())
    }

    pub fn snapshot_evidence(&self, snapshot_id: &str) -> Result<Vec<SnapshotEvidence>> {
        let conn = self.connect()?;
        let mut statement = conn.prepare(
            "SELECT event_id, live_event_id IS NOT NULL, position, event_digest, disposition, related_event_id, decision_actor, decision_reason, decided_at FROM evidence_snapshot_events WHERE snapshot_id = ?1 ORDER BY position",
        )?;
        statement
            .query_map(params![snapshot_id], snapshot_evidence_from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    pub fn evidence_snapshot(&self, id: &str) -> Result<Option<EvidenceSnapshot>> {
        let conn = self.connect()?;
        let header = conn.query_row(
            "SELECT id, workspace_id, local_date, snapshot_digest, created_at FROM evidence_snapshots WHERE id = ?1",
            params![id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get::<_, String>(2)?, row.get(3)?, row.get::<_, String>(4)?)),
        ).optional()?;
        let Some((id, workspace_id, local_date, snapshot_digest, created_at)) = header else {
            return Ok(None);
        };
        let mut statement = conn.prepare("SELECT event_id FROM evidence_snapshot_events WHERE snapshot_id = ?1 ORDER BY position")?;
        let event_ids = statement
            .query_map(params![id], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(Some(EvidenceSnapshot {
            id,
            workspace_id,
            local_date: parse_date(&local_date)?,
            snapshot_digest,
            event_ids,
            created_at: parse_time(&created_at)?,
        }))
    }

    fn validate_daily_revision_content(
        &self,
        workspace_id: &str,
        local_date: NaiveDate,
        origin: &str,
        content: &DailyRevisionContent,
        snapshot: Option<&EvidenceSnapshot>,
        context_snapshot: Option<&crate::models::ContextSnapshot>,
    ) -> Result<()> {
        anyhow::ensure!(
            matches!(content.schema_version, 1 | 2),
            "unsupported daily revision schema"
        );
        if let Some(recap) = &content.recap {
            anyhow::ensure!(
                content.schema_version == 1
                    && matches!(origin, "structured_edit" | "generated" | "regenerated"),
                "Daily recaps require a structured candidate"
            );
            let snapshot = snapshot.context("Daily recaps require a source evidence snapshot")?;
            let available = snapshot.event_ids.iter().collect::<HashSet<_>>();
            let text_length = |text: &str, maximum: usize| -> Result<usize> {
                let length = text.chars().count();
                anyhow::ensure!(
                    !text.trim().is_empty()
                        && length <= maximum
                        && !text.chars().any(char::is_control),
                    "Daily recap text must be a bounded nonempty single paragraph"
                );
                Ok(length)
            };
            let validate_fact = |fact: &crate::models::DailyRecapFact, maximum| -> Result<usize> {
                let length = text_length(&fact.text, maximum)?;
                let ids = fact.evidence_event_ids.iter().collect::<HashSet<_>>();
                anyhow::ensure!(
                    !ids.is_empty()
                        && ids.len() == fact.evidence_event_ids.len()
                        && ids.iter().all(|id| available.contains(id)),
                    "Daily recap citations must be unique source IDs from this snapshot"
                );
                Ok(length)
            };
            anyhow::ensure!(
                (1..=5).contains(&recap.topics.len()),
                "Daily recap requires one to five topics"
            );
            let mut total = validate_fact(&recap.summary, 1000)?;
            for topic in &recap.topics {
                total += text_length(&topic.title, 80)?;
                anyhow::ensure!(
                    topic.done.is_some() || topic.pending.is_some(),
                    "Daily recap topic requires Done or Pending text"
                );
                for fact in [&topic.done, &topic.pending].into_iter().flatten() {
                    total += validate_fact(fact, 320)?;
                }
            }
            anyhow::ensure!(total <= 4000, "Daily recap exceeds its total text limit");
        }
        if content.is_activity_record() {
            anyhow::ensure!(
                origin == "structured_edit" && context_snapshot.is_none(),
                "activity records are owner-authored and cannot use Knowledge"
            );
            anyhow::ensure!(
                content.open_questions.is_empty(),
                "activity records cannot infer open questions"
            );
        }
        for workstream in &content.workstreams {
            if content.is_activity_record() {
                anyhow::ensure!(
                    workstream.canonical_links.is_empty()
                        && workstream.reported_history.is_empty()
                        && [
                            &workstream.outcome,
                            &workstream.decision,
                            &workstream.trade_off,
                            &workstream.validation,
                            &workstream.blocker,
                            &workstream.follow_up
                        ]
                        .iter()
                        .all(|facts| facts.is_empty()),
                    "activity records cannot contain inferred factual fields or links"
                );
                let ids = workstream
                    .activity
                    .iter()
                    .flat_map(|entry| &entry.evidence_event_ids)
                    .collect::<Vec<_>>();
                anyhow::ensure!(
                    workstream
                        .activity
                        .iter()
                        .all(|entry| entry.evidence_event_ids.len() == 1)
                        && ids.iter().copied().collect::<HashSet<_>>().len() == ids.len(),
                    "activity entries must each reference one distinct source event"
                );
            } else {
                anyhow::ensure!(
                    workstream.activity.is_empty(),
                    "AI summaries cannot contain activity-record entries"
                );
            }
        }
        let manual_ids = content.manual_entry_ids.iter().collect::<HashSet<_>>();
        anyhow::ensure!(
            manual_ids.len() == content.manual_entry_ids.len(),
            "manual entry IDs must be unique"
        );
        let available_manual_ids = self
            .manual_daily_entries(workspace_id, local_date)?
            .into_iter()
            .map(|entry| entry.id)
            .collect::<HashSet<_>>();
        anyhow::ensure!(
            manual_ids
                .iter()
                .all(|entry_id| available_manual_ids.contains(entry_id.as_str())),
            "proposal contains a manual entry from a different day"
        );
        if origin == "manual" {
            anyhow::ensure!(
                snapshot.is_none(),
                "manual revision cannot have automated evidence"
            );
            anyhow::ensure!(
                content.workstreams.is_empty(),
                "manual revision cannot have workstreams"
            );
            anyhow::ensure!(
                !manual_ids.is_empty(),
                "manual revision requires a manual entry"
            );
            return Ok(());
        }
        let Some(snapshot) = snapshot else {
            anyhow::ensure!(
                content.workstreams.is_empty() && !manual_ids.is_empty(),
                "revision without a snapshot must contain only manual entries"
            );
            return Ok(());
        };
        validate_daily_evidence_content(
            &content.workstreams,
            &snapshot.event_ids,
            context_snapshot.map(|snapshot| &snapshot.payload),
        )
    }

    pub fn proposal_revision(&self, id: &str) -> Result<Option<ProposalRevision>> {
        self.connect()?.query_row(
            "SELECT id, workspace_id, local_date, snapshot_id, revision_number, origin, content_json, content_hash, created_at FROM proposal_revisions WHERE id = ?1",
            params![id],
            proposal_revision_from_row,
        ).optional().map_err(Into::into)
    }
}

fn validate_comparison_fingerprint(value: &str, kind: &str) -> Result<()> {
    anyhow::ensure!(
        value.len() == 64
            && value
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()),
        "context comparison {kind} fingerprint must be lowercase SHA-256"
    );
    Ok(())
}

fn ensure_context_comparison_inputs_match(
    conn: &Connection,
    comparison: &ContextComparison,
    context_hash: &str,
    without_context_hash: &str,
    model_fingerprint: &str,
    contract_fingerprint: &str,
) -> Result<()> {
    let (arm_a_hash, arm_b_hash, arm_a_kind): (String, String, String) = conn.query_row(
        "SELECT arm_a_content_hash, arm_b_content_hash, arm_a_kind FROM context_comparisons WHERE id = ?1",
        params![comparison.id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let inputs_match = if arm_a_kind == "context" {
        arm_a_hash == context_hash && arm_b_hash == without_context_hash
    } else {
        arm_a_kind == "without_context"
            && arm_a_hash == without_context_hash
            && arm_b_hash == context_hash
    };
    anyhow::ensure!(
        inputs_match
            && comparison.model_fingerprint == model_fingerprint
            && comparison.contract_fingerprint == contract_fingerprint,
        "context comparison already exists with different immutable inputs"
    );
    Ok(())
}

fn context_comparison_from_row(row: &Row<'_>) -> rusqlite::Result<ContextComparison> {
    let local_date: String = row.get(3)?;
    let arm_a_json: String = row.get(7)?;
    let arm_b_json: String = row.get(8)?;
    let stored_arm_a_kind: String = row.get(9)?;
    let state: String = row.get(12)?;
    let created_at: String = row.get(18)?;
    let decided_at: Option<String> = row.get(19)?;
    let decision = if state == "decided" {
        let decided_at = decided_at.ok_or_else(|| {
            rusqlite::Error::InvalidColumnType(
                19,
                "decided_at".to_owned(),
                rusqlite::types::Type::Null,
            )
        })?;
        Some(ContextComparisonDecision {
            selected_arm: row.get(13)?,
            usefulness: row.get(14)?,
            less_editing: row.get(15)?,
            note: row.get(16)?,
            promoted_revision_id: row.get(17)?,
            decided_at: parse_time(&decided_at).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    19,
                    rusqlite::types::Type::Text,
                    error.into(),
                )
            })?,
        })
    } else {
        None
    };
    Ok(ContextComparison {
        id: row.get(0)?,
        schema_version: row.get(1)?,
        workspace_id: row.get(2)?,
        local_date: parse_date(&local_date).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, error.into())
        })?,
        source_revision_id: row.get(4)?,
        snapshot_id: row.get(5)?,
        context_snapshot_id: row.get(6)?,
        arm_a_content: serde_json::from_str(&arm_a_json).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(7, rusqlite::types::Type::Text, error.into())
        })?,
        arm_b_content: serde_json::from_str(&arm_b_json).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(8, rusqlite::types::Type::Text, error.into())
        })?,
        arm_a_kind: (state == "decided").then_some(stored_arm_a_kind),
        model_fingerprint: row.get(10)?,
        contract_fingerprint: row.get(11)?,
        state,
        decision,
        created_at: parse_time(&created_at).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(18, rusqlite::types::Type::Text, error.into())
        })?,
    })
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn validate_apply_operation_input(input: &PrepareApplyOperation) -> Result<()> {
    anyhow::ensure!(
        !input.id.is_empty()
            && input.id.len() <= 200
            && input
                .id
                .bytes()
                .all(|byte| { byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.') }),
        "apply operation ID is invalid"
    );
    anyhow::ensure!(
        !input.workspace_id.trim().is_empty() && !input.revision_id.trim().is_empty(),
        "apply workspace and revision IDs are required"
    );
    validate_sha256(&input.revision_content_hash, "revision content")?;
    if let Some(hash) = &input.expected_old_block_hash {
        validate_sha256(hash, "expected old block")?;
    }
    validate_sha256(&input.intended_new_block_hash, "intended new block")?;
    validate_sha256(
        &input.expected_original_content_hash,
        "expected original content",
    )?;
    validate_sha256(
        &input.intended_updated_content_hash,
        "intended updated content",
    )?;
    validate_relative_path(&input.destination_path)?;
    anyhow::ensure!(
        !input.temporary_name.is_empty()
            && input.temporary_name.len() <= 255
            && !input.temporary_name.contains(['/', '\\', '\0'])
            && input.temporary_name.starts_with('.')
            && input.temporary_name.ends_with(".tmp"),
        "apply temporary filename is invalid"
    );
    anyhow::ensure!(
        input.recovery_payload.is_some() ^ input.recovery_path.is_some(),
        "provide exactly one recovery payload or recovery path"
    );
    anyhow::ensure!(
        input
            .recovery_payload
            .as_ref()
            .is_none_or(|payload| payload.len() <= 16 * 1024 * 1024),
        "apply recovery payload is too large"
    );
    anyhow::ensure!(
        input.recovery_path.as_ref().is_none_or(|path| {
            let path = path.trim();
            !path.is_empty() && path.len() <= 4096 && !path.contains('\0')
        }),
        "apply recovery path is invalid"
    );
    if let Some(payload) = &input.recovery_payload {
        anyhow::ensure!(
            digest(payload) == input.expected_original_content_hash,
            "apply recovery payload does not match the expected original content hash"
        );
        if !input.expected_target_exists {
            anyhow::ensure!(
                payload.is_empty(),
                "a missing apply target must have an empty recovery payload"
            );
        }
    }
    let target_name = std::path::Path::new(&input.destination_path)
        .file_name()
        .and_then(|value| value.to_str())
        .context("apply destination filename is invalid")?;
    anyhow::ensure!(
        input.temporary_name == format!(".{target_name}.log-inbox-{}.tmp", input.id),
        "apply temporary filename does not match the operation identity"
    );
    Ok(())
}

fn validate_sha256(value: &str, label: &str) -> Result<()> {
    anyhow::ensure!(
        value.len() == 64
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
        "{label} hash must be a lowercase SHA-256 digest"
    );
    Ok(())
}

fn operation_matches_input(operation: &ApplyOperation, input: &PrepareApplyOperation) -> bool {
    operation.id == input.id
        && operation.workspace_id == input.workspace_id
        && operation.local_date == input.local_date
        && operation.revision_id == input.revision_id
        && operation.revision_content_hash == input.revision_content_hash
        && operation.destination_path == input.destination_path
        && operation.expected_old_block_hash == input.expected_old_block_hash
        && operation.intended_new_block_hash == input.intended_new_block_hash
        && operation.expected_target_exists == Some(input.expected_target_exists)
        && operation.expected_original_content_hash.as_deref()
            == Some(input.expected_original_content_hash.as_str())
        && operation.intended_updated_content_hash.as_deref()
            == Some(input.intended_updated_content_hash.as_str())
        && operation.temporary_name.as_deref() == Some(input.temporary_name.as_str())
        && operation.recovery_payload == input.recovery_payload
        && operation.recovery_path == input.recovery_path
}

fn valid_apply_state(state: &str) -> bool {
    matches!(
        state,
        "prepared" | "writing" | "written" | "finalized" | "failed" | "reconciliation_required"
    )
}

fn allowed_apply_transition(current: &str, next: &str) -> bool {
    matches!(
        (current, next),
        ("prepared", "writing" | "failed" | "reconciliation_required")
            | ("writing", "written" | "failed" | "reconciliation_required")
            | ("written", "reconciliation_required")
            | ("failed", "prepared" | "reconciliation_required")
            | ("reconciliation_required", "prepared" | "written")
    )
}

fn apply_operation_from_row(row: &Row<'_>) -> rusqlite::Result<ApplyOperation> {
    let local_date: String = row.get(2)?;
    let created_at: String = row.get(12)?;
    let updated_at: String = row.get(13)?;
    Ok(ApplyOperation {
        id: row.get(0)?,
        workspace_id: row.get(1)?,
        local_date: parse_date(&local_date).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, error.into())
        })?,
        revision_id: row.get(3)?,
        revision_content_hash: row.get(4)?,
        destination_path: row.get(5)?,
        expected_old_block_hash: row.get(6)?,
        intended_new_block_hash: row.get(7)?,
        recovery_payload: row.get(8)?,
        recovery_path: row.get(9)?,
        state: row.get(10)?,
        failure_reason: row.get(11)?,
        expected_target_exists: row.get(14)?,
        expected_original_content_hash: row.get(15)?,
        intended_updated_content_hash: row.get(16)?,
        temporary_name: row.get(17)?,
        created_at: parse_time(&created_at).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(12, rusqlite::types::Type::Text, error.into())
        })?,
        updated_at: parse_time(&updated_at).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(13, rusqlite::types::Type::Text, error.into())
        })?,
    })
}

pub fn evidence_event_digest(event: &crate::models::StoredLogEvent) -> Result<String> {
    let immutable_envelope = serde_json::json!({
        "id": event.id,
        "received_at": event.received_at,
        "timestamp": event.timestamp,
        "source": event.source,
        "level": event.level,
        "message": event.message,
        "metadata": event.metadata,
        "fingerprint": event.fingerprint,
        "truncated": event.truncated,
    });
    Ok(digest(&serde_json::to_vec(&immutable_envelope)?))
}

fn validate_relative_path(path: &str) -> Result<()> {
    let candidate = std::path::Path::new(path);
    anyhow::ensure!(
        !path.trim().is_empty() && !candidate.is_absolute(),
        "daily destination must be a relative path"
    );
    anyhow::ensure!(
        candidate
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_))),
        "daily destination cannot contain traversal"
    );
    Ok(())
}

fn parse_date(value: &str) -> Result<NaiveDate> {
    NaiveDate::parse_from_str(value, "%Y-%m-%d").map_err(Into::into)
}
fn parse_time(value: &str) -> Result<DateTime<Utc>> {
    Ok(DateTime::parse_from_rfc3339(value)?.with_timezone(&Utc))
}

fn daily_day_from_row(row: &Row<'_>) -> rusqlite::Result<DailyDay> {
    let parse = |index, value: String| {
        parse_time(&value).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                index,
                rusqlite::types::Type::Text,
                error.into(),
            )
        })
    };
    let local_date: String = row.get(1)?;
    Ok(DailyDay {
        workspace_id: row.get(0)?,
        local_date: NaiveDate::parse_from_str(&local_date, "%Y-%m-%d").map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, error.into())
        })?,
        timezone: row.get(2)?,
        start_utc: parse(3, row.get(3)?)?,
        end_utc: parse(4, row.get(4)?)?,
        destination_path: row.get(5)?,
        template_revision: row.get(6)?,
        block_id: row.get(7)?,
        generation_status: row.get(8)?,
        review_status: row.get(9)?,
        freshness: row.get(10)?,
        current_revision_id: row.get(11)?,
        created_at: parse(12, row.get(12)?)?,
        updated_at: parse(13, row.get(13)?)?,
    })
}

fn daily_automation_settings_from_row(row: &Row<'_>) -> rusqlite::Result<DailyAutomationSettings> {
    let updated_at: String = row.get(7)?;
    Ok(DailyAutomationSettings {
        workspace_id: row.get(0)?,
        enabled: row.get(1)?,
        generation_time: row.get(2)?,
        catch_up_days: row.get(3)?,
        raw_retention_days: row.get(4)?,
        audit_retention_days: row.get(5)?,
        recovery_retention_days: row.get(6)?,
        updated_at: parse_time(&updated_at).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(7, rusqlite::types::Type::Text, error.into())
        })?,
    })
}

fn daily_schedule_run_from_row(row: &Row<'_>) -> rusqlite::Result<DailyScheduleRun> {
    let local_date: String = row.get(1)?;
    let scheduled_at: String = row.get(4)?;
    let next_attempt_at: String = row.get(7)?;
    let lease_expires_at: Option<String> = row.get(9)?;
    let claimed_at: Option<String> = row.get(10)?;
    let completed_at: Option<String> = row.get(11)?;
    let updated_at: String = row.get(13)?;
    Ok(DailyScheduleRun {
        workspace_id: row.get(0)?,
        local_date: parse_date(&local_date).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, error.into())
        })?,
        state: row.get(2)?,
        attempts: row.get(3)?,
        scheduled_at: parse_time(&scheduled_at).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, error.into())
        })?,
        timezone: row.get(5)?,
        settings_revision: row.get(6)?,
        next_attempt_at: parse_time(&next_attempt_at).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(7, rusqlite::types::Type::Text, error.into())
        })?,
        claim_token: row.get(8)?,
        lease_expires_at: lease_expires_at
            .map(|value| parse_time(&value))
            .transpose()
            .map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    9,
                    rusqlite::types::Type::Text,
                    error.into(),
                )
            })?,
        claimed_at: claimed_at
            .map(|value| parse_time(&value))
            .transpose()
            .map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    10,
                    rusqlite::types::Type::Text,
                    error.into(),
                )
            })?,
        completed_at: completed_at
            .map(|value| parse_time(&value))
            .transpose()
            .map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    11,
                    rusqlite::types::Type::Text,
                    error.into(),
                )
            })?,
        last_error: row.get(12)?,
        updated_at: parse_time(&updated_at).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(13, rusqlite::types::Type::Text, error.into())
        })?,
    })
}

fn proposal_revision_from_row(row: &Row<'_>) -> rusqlite::Result<ProposalRevision> {
    let local_date: String = row.get(2)?;
    let content_json: String = row.get(6)?;
    let created: String = row.get(8)?;
    Ok(ProposalRevision {
        id: row.get(0)?,
        workspace_id: row.get(1)?,
        local_date: parse_date(&local_date).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, e.into())
        })?,
        snapshot_id: row.get(3)?,
        revision_number: row.get(4)?,
        origin: row.get(5)?,
        content: serde_json::from_str(&content_json).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(6, rusqlite::types::Type::Text, e.into())
        })?,
        content_hash: row.get(7)?,
        created_at: parse_time(&created).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(8, rusqlite::types::Type::Text, e.into())
        })?,
    })
}

// Keep Time report attribution on the original rows, but never reuse a fact
// whose cited evidence was excluded in the approved projection.
fn review_content_on(conn: &Connection, content: &str, snapshot: Option<&str>) -> Result<String> {
    let mut value: Value = serde_json::from_str(content)?;
    let excluded: HashSet<String>=match snapshot {
        Some(id)=>conn.prepare("SELECT event_id FROM evidence_snapshot_events WHERE snapshot_id=?1 AND disposition IS NOT NULL AND disposition!='include'")?.query_map(params![id],|r|r.get(0))?.collect::<rusqlite::Result<_>>()?,
        None=>HashSet::new()
    };
    fn visible(value: &mut Value, excluded: &HashSet<String>) -> bool {
        let Some(ids) = value.get("evidence_event_ids").and_then(Value::as_array) else {
            return true;
        };
        if !ids
            .iter()
            .filter_map(Value::as_str)
            .any(|id| excluded.contains(id))
        {
            return true;
        }
        let Ok(mut fact) = serde_json::from_value::<crate::models::DailyFact>(value.clone()) else {
            return false;
        };
        if fact.source_clauses.is_empty()
            || !crate::models::daily_source_clauses_are_valid(
                &fact.text,
                &fact.evidence_event_ids,
                &fact.source_clauses,
            )
        {
            return false;
        }
        fact.source_clauses
            .retain(|c| !excluded.contains(&c.evidence_event_id));
        if fact.source_clauses.is_empty() {
            return false;
        }
        fact.text = fact
            .source_clauses
            .iter()
            .map(|c| c.text.as_str())
            .collect::<Vec<_>>()
            .join("; ");
        fact.evidence_event_ids.retain(|id| !excluded.contains(id));
        *value = serde_json::to_value(fact).expect("Daily fact serializes");
        true
    }
    if let Some(streams) = value.get_mut("workstreams").and_then(Value::as_array_mut) {
        for stream in streams {
            if let Some(ids) = stream
                .get_mut("evidence_event_ids")
                .and_then(Value::as_array_mut)
            {
                ids.retain(|id| !id.as_str().is_some_and(|id| excluded.contains(id)));
            }
            for field in [
                "outcome",
                "decision",
                "trade_off",
                "validation",
                "blocker",
                "follow_up",
                "activity",
            ] {
                if let Some(facts) = stream.get_mut(field).and_then(Value::as_array_mut) {
                    facts.retain_mut(|f| visible(f, &excluded));
                }
            }
        }
    }
    if let Some(recap) = value.get_mut("recap") {
        if let Some(summary) = recap.get_mut("summary")
            && !visible(summary, &excluded)
        {
            *summary = Value::Null;
        }
        if let Some(topics) = recap.get_mut("topics").and_then(Value::as_array_mut) {
            for topic in topics {
                for field in ["done", "pending"] {
                    if let Some(fact) = topic.get_mut(field)
                        && !visible(fact, &excluded)
                    {
                        *fact = Value::Null;
                    }
                }
            }
        }
    }
    if let Some(map) = value.as_object_mut() {
        map.insert("_reviewed_projection".into(), Value::Bool(true));
    }
    Ok(serde_json::to_string(&value)?)
}

fn review_projection_on(conn: &Connection, workspace: &str, date: NaiveDate) -> Result<String> {
    let mut hash = Sha256::new();
    for query in [
        "SELECT COALESCE(current_revision_id,'') FROM daily_days WHERE workspace_id=?1 AND local_date=?2",
        "SELECT id,text,references_json,COALESCE(deleted_at,'') FROM manual_daily_entries WHERE workspace_id=?1 AND local_date=?2 ORDER BY id",
        "SELECT e.event_id,COALESCE(e.disposition,''),COALESCE(e.related_event_id,'') FROM evidence_snapshot_events e JOIN proposal_revisions r ON r.snapshot_id=e.snapshot_id JOIN daily_days d ON d.current_revision_id=r.id WHERE d.workspace_id=?1 AND d.local_date=?2 ORDER BY e.event_id",
    ] {
        let mut statement = conn.prepare(query)?;
        let columns = statement.column_count();
        let rows = statement.query_map(params![workspace, date.to_string()], |r| {
            (0..columns)
                .map(|i| r.get::<_, String>(i))
                .collect::<rusqlite::Result<Vec<_>>>()
        })?;
        for row in rows {
            hash.update(serde_json::to_vec(&row?)?);
        }
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn manual_entries_on(
    conn: &rusqlite::Connection,
    workspace_id: &str,
    local_date: NaiveDate,
) -> Result<Vec<ManualDailyEntry>> {
    let mut statement = conn.prepare(
        "SELECT id, workspace_id, local_date, text, references_json, created_at, updated_at FROM manual_daily_entries WHERE workspace_id = ?1 AND local_date = ?2 AND deleted_at IS NULL ORDER BY created_at, id",
    )?;
    let mut entries = statement
        .query_map(
            params![workspace_id, local_date.to_string()],
            manual_entry_from_row,
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    // Notes made before `manual_date` existed belong to the local day their
    // timestamp falls in (the frozen day, else the workspace time zone).
    let window = conn
        .query_row(
            "SELECT start_utc, end_utc FROM daily_days WHERE workspace_id = ?1 AND local_date = ?2",
            params![workspace_id, local_date.to_string()],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()?
        .or_else(|| {
            let timezone: String = conn
                .query_row(
                    "SELECT timezone FROM workspace_profiles WHERE id = ?1",
                    params![workspace_id],
                    |row| row.get(0),
                )
                .optional()
                .ok()??;
            let day = resolve_day(local_date, &timezone).ok()?;
            Some((day.start_utc.to_rfc3339(), day.end_utc.to_rfc3339()))
        })
        .unwrap_or_default();
    let mut statement = conn.prepare(
        "SELECT id, received_at, message, metadata_json FROM log_events WHERE source = ?1 AND COALESCE(json_extract(metadata_json, '$.manual_entry_deleted'), 0) = 0 AND (json_extract(metadata_json, '$.manual_date') = ?2 OR (json_extract(metadata_json, '$.manual_date') IS NULL AND ?3 != '' AND timestamp >= ?3 AND timestamp < ?4)) ORDER BY timestamp, received_at, id",
    )?;
    let owner_notes = statement
        .query_map(
            params![
                crate::manual_entry::MANUAL_SOURCE,
                local_date.to_string(),
                window.0,
                window.1
            ],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, received_at, message, metadata_json) in owner_notes {
        let metadata: serde_json::Map<String, Value> =
            serde_json::from_str(&metadata_json).unwrap_or_default();
        let mut details = Vec::new();
        if let Some(path) = metadata.get("space_path").and_then(Value::as_array) {
            let names = path.iter().filter_map(Value::as_str).collect::<Vec<_>>();
            if !names.is_empty() {
                details.push(names.join(" › "));
            }
        }
        if let Some(minutes) = metadata.get("manual_minutes").and_then(Value::as_i64) {
            details.push(match (minutes / 60, minutes % 60) {
                (0, m) => format!("{m}m"),
                (h, 0) => format!("{h}h"),
                (h, m) => format!("{h}h {m}m"),
            });
        }
        let text = if details.is_empty() {
            message
        } else {
            format!("{message} ({})", details.join(", "))
        };
        let received_at = parse_time(&received_at)?;
        entries.push(ManualDailyEntry {
            id,
            workspace_id: workspace_id.to_owned(),
            local_date,
            text,
            references: Vec::new(),
            created_at: received_at,
            updated_at: received_at,
        });
    }
    Ok(entries)
}

fn manual_entry_from_row(row: &Row<'_>) -> rusqlite::Result<ManualDailyEntry> {
    let local_date: String = row.get(2)?;
    let references: String = row.get(4)?;
    let created_at: String = row.get(5)?;
    let updated_at: String = row.get(6)?;
    Ok(ManualDailyEntry {
        id: row.get(0)?,
        workspace_id: row.get(1)?,
        local_date: parse_date(&local_date).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, error.into())
        })?,
        text: row.get(3)?,
        references: serde_json::from_str(&references).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, error.into())
        })?,
        created_at: parse_time(&created_at).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(5, rusqlite::types::Type::Text, error.into())
        })?,
        updated_at: parse_time(&updated_at).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(6, rusqlite::types::Type::Text, error.into())
        })?,
    })
}

fn daily_dismissal_from_row(row: &Row<'_>) -> rusqlite::Result<DailyDismissal> {
    let local_date: String = row.get(1)?;
    let dismissed_at: String = row.get(4)?;
    let reopened_at: Option<String> = row.get(5)?;
    Ok(DailyDismissal {
        workspace_id: row.get(0)?,
        local_date: NaiveDate::parse_from_str(&local_date, "%Y-%m-%d").map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, error.into())
        })?,
        revision_id: row.get(2)?,
        revision_content_hash: row.get(3)?,
        dismissed_at: parse_time(&dismissed_at).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, error.into())
        })?,
        reopened_at: reopened_at
            .map(|value| {
                parse_time(&value).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        5,
                        rusqlite::types::Type::Text,
                        error.into(),
                    )
                })
            })
            .transpose()?,
    })
}

/// A skipped update stays skipped when the draft is rebuilt: copy the day's
/// active skips onto the new revision, except for events the new revision's
/// snapshot now includes. Callers then retire the old revision's rows.
fn carry_skipped_evidence_forward(
    transaction: &Connection,
    workspace_id: &str,
    local_date: NaiveDate,
    new_revision_id: &str,
) -> rusqlite::Result<usize> {
    transaction.execute(
        r#"INSERT OR IGNORE INTO daily_evidence_deferrals
           (workspace_id, local_date, revision_id, event_id, live_event_id,
            event_digest, deferred_at, reopened_at)
           SELECT deferral.workspace_id, deferral.local_date, ?3, deferral.event_id,
                  deferral.live_event_id, deferral.event_digest, deferral.deferred_at, NULL
           FROM daily_evidence_deferrals AS deferral
           JOIN proposal_revisions AS revision ON revision.id = ?3
           WHERE deferral.workspace_id = ?1 AND deferral.local_date = ?2
             AND deferral.revision_id != ?3 AND deferral.reopened_at IS NULL
             AND deferral.live_event_id IS NOT NULL
             AND NOT EXISTS (
                 SELECT 1 FROM evidence_snapshot_events AS evidence
                 WHERE evidence.snapshot_id = revision.snapshot_id
                   AND evidence.event_id = deferral.event_id
             )"#,
        params![workspace_id, local_date.to_string(), new_revision_id],
    )
}

fn daily_evidence_deferral_from_row(row: &Row<'_>) -> rusqlite::Result<DailyEvidenceDeferral> {
    let local_date: String = row.get(1)?;
    let deferred_at: String = row.get(6)?;
    let reopened_at: Option<String> = row.get(7)?;
    Ok(DailyEvidenceDeferral {
        workspace_id: row.get(0)?,
        local_date: parse_date(&local_date).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, error.into())
        })?,
        revision_id: row.get(2)?,
        event_id: row.get(3)?,
        available: row.get(4)?,
        event_digest: row.get(5)?,
        deferred_at: parse_time(&deferred_at).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(6, rusqlite::types::Type::Text, error.into())
        })?,
        reopened_at: reopened_at
            .map(|value| {
                parse_time(&value).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        7,
                        rusqlite::types::Type::Text,
                        error.into(),
                    )
                })
            })
            .transpose()?,
    })
}

fn snapshot_evidence_from_row(row: &Row<'_>) -> rusqlite::Result<SnapshotEvidence> {
    let decided_at: Option<String> = row.get(8)?;
    Ok(SnapshotEvidence {
        event_id: row.get(0)?,
        available: row.get(1)?,
        position: row.get(2)?,
        event_digest: row.get(3)?,
        disposition: row.get(4)?,
        related_event_id: row.get(5)?,
        decision_actor: row.get(6)?,
        decision_reason: row.get(7)?,
        decided_at: decided_at
            .map(|value| {
                parse_time(&value).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        8,
                        rusqlite::types::Type::Text,
                        error.into(),
                    )
                })
            })
            .transpose()?,
    })
}

/// Validate the persisted evidence and frozen Knowledge contract without database access.
pub fn validate_daily_evidence_content(
    workstreams: &[DailyWorkstream],
    expected_event_ids: &[String],
    context_payload: Option<&serde_json::Value>,
) -> Result<()> {
    validate_daily_workstream_content_bound(workstreams)?;
    validate_workstream_evidence(workstreams, expected_event_ids)?;
    validate_context_links(workstreams, context_payload)
}

/// Check the exact persisted workstream representation, including duplicated clause maps.
/// Legacy workstreams without retained history keep their existing acceptance contract.
pub fn validate_daily_workstream_content_bound(workstreams: &[DailyWorkstream]) -> Result<()> {
    anyhow::ensure!(
        workstreams
            .iter()
            .all(|workstream| workstream.reported_history.is_empty())
            || serde_json::to_vec(workstreams)?.len() <= 512 * 1024,
        "daily workstreams exceed the bounded content limit"
    );
    Ok(())
}

fn validate_workstream_evidence(
    workstreams: &[DailyWorkstream],
    expected_event_ids: &[String],
) -> Result<()> {
    anyhow::ensure!(
        !workstreams.is_empty(),
        "automated revision requires a workstream"
    );
    let expected = expected_event_ids
        .iter()
        .map(String::as_str)
        .collect::<HashSet<_>>();
    let mut covered = HashSet::new();
    let mut workstream_ids = HashSet::new();
    for workstream in workstreams {
        anyhow::ensure!(
            !workstream.id.trim().is_empty() && !workstream.title.trim().is_empty(),
            "workstream ID and title are required"
        );
        anyhow::ensure!(
            workstream
                .canonical_links
                .iter()
                .all(|link| crate::context_store::valid_canonical_wikilink(link)),
            "canonical links must be bounded wikilinks"
        );
        anyhow::ensure!(
            workstream_ids.insert(&workstream.id),
            "workstream IDs must be unique"
        );
        let workstream_evidence = workstream
            .evidence_event_ids
            .iter()
            .map(String::as_str)
            .collect::<HashSet<_>>();
        anyhow::ensure!(
            workstream_evidence.len() == workstream.evidence_event_ids.len()
                && !workstream_evidence.is_empty(),
            "workstream evidence must be nonempty and unique"
        );
        anyhow::ensure!(
            workstream_evidence
                .iter()
                .all(|event_id| expected.contains(event_id)),
            "workstream contains evidence outside its snapshot"
        );
        anyhow::ensure!(
            workstream_evidence
                .iter()
                .all(|event_id| covered.insert(*event_id)),
            "snapshot evidence appears in multiple workstreams"
        );
        anyhow::ensure!(
            workstream.reported_history.len() <= 1024,
            "reported history exceeds the bounded source-card limit"
        );
        for report in &workstream.reported_history {
            anyhow::ensure!(
                matches!(
                    report.original_field.as_str(),
                    "outcome" | "decision" | "trade_off" | "validation" | "blocker" | "follow_up"
                ),
                "reported history has an unknown original field"
            );
            anyhow::ensure!(
                report.fact.evidence_event_ids.len() == 1
                    && report.fact.source_clauses.len() == 1
                    && report.fact.text.chars().count()
                        <= crate::models::MAX_DAILY_SOURCE_FACT_CHARS,
                "reported history must retain one bounded source-owned clause"
            );
        }
        let facts = [
            &workstream.outcome,
            &workstream.decision,
            &workstream.trade_off,
            &workstream.validation,
            &workstream.blocker,
            &workstream.follow_up,
            &workstream.activity,
        ]
        .into_iter()
        .flatten()
        .chain(
            workstream
                .reported_history
                .iter()
                .map(|report| &report.fact),
        )
        .collect::<Vec<_>>();
        anyhow::ensure!(!facts.is_empty(), "workstream requires a factual field");
        let mut supported = HashSet::new();
        for fact in facts {
            anyhow::ensure!(
                !fact.text.trim().is_empty() && !fact.evidence_event_ids.is_empty(),
                "daily fact requires text and evidence"
            );
            anyhow::ensure!(
                crate::models::daily_source_clauses_are_valid(
                    &fact.text,
                    &fact.evidence_event_ids,
                    &fact.source_clauses
                ),
                "daily fact source clauses must match its text, evidence and bounds"
            );
            for event_id in &fact.evidence_event_ids {
                anyhow::ensure!(
                    workstream_evidence.contains(event_id.as_str()),
                    "daily fact cites evidence outside its workstream"
                );
                supported.insert(event_id.as_str());
            }
        }
        anyhow::ensure!(
            supported == workstream_evidence,
            "workstream evidence must support a factual field"
        );
    }
    anyhow::ensure!(
        covered == expected,
        "proposal does not cover the complete snapshot"
    );
    Ok(())
}

fn validate_context_links(
    workstreams: &[DailyWorkstream],
    context_payload: Option<&serde_json::Value>,
) -> Result<()> {
    for workstream in workstreams {
        let allowed = context_payload
            .and_then(|payload| payload.get("workstream_links"))
            .and_then(serde_json::Value::as_object)
            .and_then(|links| links.get(&workstream.id))
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .collect::<HashSet<_>>();
        anyhow::ensure!(
            workstream
                .canonical_links
                .iter()
                .all(|link| allowed.contains(link.as_str())),
            "canonical link is not authorized by the frozen Knowledge context"
        );
        if !workstream.canonical_links.is_empty() {
            let expected_evidence = context_payload
                .and_then(|payload| payload.get("workstream_evidence"))
                .and_then(serde_json::Value::as_object)
                .and_then(|groups| groups.get(&workstream.id))
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(serde_json::Value::as_str)
                .collect::<HashSet<_>>();
            let actual_evidence = workstream
                .evidence_event_ids
                .iter()
                .map(String::as_str)
                .collect::<HashSet<_>>();
            anyhow::ensure!(
                !expected_evidence.is_empty() && actual_evidence == expected_evidence,
                "canonical link is not authorized for this workstream evidence"
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{DailyFact, LogEventInput, WorkspaceProfile};

    struct ContextComparisonFixture {
        store: Store,
        profile: WorkspaceProfile,
        date: NaiveDate,
        snapshot: EvidenceSnapshot,
        context_snapshot: crate::models::ContextSnapshot,
        source: ProposalRevision,
        context_content: DailyRevisionContent,
        without_context_content: DailyRevisionContent,
    }

    #[test]
    fn stored_clause_maps_require_exact_text_unique_sources_and_bounds() {
        let value = serde_json::json!({"schema_version":1,"manual_entry_ids":[],"workstreams":[{"id":"work","title":"Reported checks","evidence_event_ids":["a","b"],"validation":[{"text":"A; B","evidence_event_ids":["a","b"],"source_clauses":[{"text":"A","evidence_event_id":"a"},{"text":"B","evidence_event_id":"b"}]}]}]});
        let content: DailyRevisionContent = serde_json::from_value(value.clone()).unwrap();
        validate_workstream_evidence(&content.workstreams, &["a".into(), "b".into()]).unwrap();
        let mut cases = Vec::new();
        let mut bad = value.clone();
        bad["workstreams"][0]["validation"][0]["text"] = serde_json::json!("Changed prose");
        cases.push(bad);
        let mut bad = value.clone();
        bad["workstreams"][0]["validation"][0]["source_clauses"][1]["evidence_event_id"] =
            serde_json::json!("a");
        cases.push(bad);
        let mut bad = value.clone();
        bad["workstreams"][0]["validation"][0]["source_clauses"][1]["text"] =
            serde_json::json!("x".repeat(321));
        cases.push(bad);
        for bad in cases {
            let content: DailyRevisionContent = serde_json::from_value(bad).unwrap();
            assert!(
                validate_workstream_evidence(&content.workstreams, &["a".into(), "b".into()])
                    .unwrap_err()
                    .to_string()
                    .contains("source clauses")
            );
        }
        let mut legacy = value;
        legacy["workstreams"][0]["validation"][0]
            .as_object_mut()
            .unwrap()
            .remove("source_clauses");
        let legacy: DailyRevisionContent = serde_json::from_value(legacy).unwrap();
        assert!(
            legacy.workstreams[0].validation[0]
                .source_clauses
                .is_empty()
        );
        assert!(
            serde_json::to_value(&legacy).unwrap()["workstreams"][0]["validation"][0]
                .get("source_clauses")
                .is_none()
        );
    }

    #[test]
    fn reported_history_completes_coverage_without_expanding_highlights() {
        let mut content = comparison_content("a", "Highlights", vec![]);
        let work = &mut content.workstreams[0];
        for index in 0..20 {
            let id = format!("source-{index}");
            work.evidence_event_ids.push(id.clone());
            work.reported_history.push(crate::models::ReportedFact {
                original_field: "follow_up".into(),
                fact: DailyFact {
                    text: format!("Earlier report {index}: acceptance pending."),
                    evidence_event_ids: vec![id.clone()],
                    source_clauses: vec![crate::models::DailySourceClause {
                        text: format!("Earlier report {index}: acceptance pending."),
                        evidence_event_id: id,
                    }],
                },
            });
        }
        let expected = work.evidence_event_ids.clone();
        validate_daily_evidence_content(&content.workstreams, &expected, None).unwrap();
        let good = content.clone();
        content.workstreams[0].outcome.clear();
        assert!(validate_daily_evidence_content(&content.workstreams, &expected, None).is_err());
        // A start-only group can retain reports without inventing an outcome.
        content.workstreams[0].evidence_event_ids.remove(0);
        validate_daily_evidence_content(&content.workstreams, &expected[1..], None).unwrap();
        for mutation in ["field", "owner", "map", "bounds", "links", "missing"] {
            let mut bad = good.clone();
            let work = &mut bad.workstreams[0];
            match mutation {
                "field" => work.reported_history[0].original_field = "activity".into(),
                "owner" => {
                    work.reported_history[0].fact.evidence_event_ids = vec!["foreign".into()]
                }
                "map" => work.reported_history[0].fact.source_clauses[0].text = "forged".into(),
                "bounds" => work.reported_history = vec![work.reported_history[0].clone(); 1025],
                "links" => work.canonical_links = vec!["[[Products/Unknown]]".into()],
                "missing" => {
                    work.reported_history.pop();
                }
                _ => unreachable!(),
            }
            assert!(
                validate_daily_evidence_content(&bad.workstreams, &expected, None).is_err(),
                "{mutation}"
            );
        }
    }

    #[test]
    fn history_bound_preserves_legacy_large_activity_records() {
        let mut content = comparison_content("a", "Owner activity", vec![]);
        let work = &mut content.workstreams[0];
        work.activity = vec![DailyFact {
            text: "x".repeat(600_000),
            evidence_event_ids: vec!["a".into()],
            source_clauses: vec![],
        }];
        work.outcome.clear();
        validate_daily_evidence_content(&content.workstreams, &["a".into()], None).unwrap();
        assert!(
            serde_json::to_value(&content).unwrap()["workstreams"][0]
                .get("reported_history")
                .is_none()
        );
    }

    #[test]
    fn editorial_recaps_validate_sources_and_preserve_the_source_revision() {
        use crate::models::{DailyRecap, DailyRecapFact, DailyRecapTopic};
        let fixture = context_comparison_fixture();
        let original: DailyRevisionContent =
            serde_json::from_value(fixture.source.content.clone()).unwrap();
        let legacy = serde_json::to_value(&original).unwrap();
        assert!(legacy.get("recap").is_none());
        assert_eq!(
            digest(serde_json::to_string(&legacy).unwrap().as_bytes()),
            fixture.source.content_hash
        );
        let fact = DailyRecapFact {
            text: "Implemented the draft; live acceptance remains pending.".into(),
            evidence_event_ids: fixture.snapshot.event_ids.clone(),
        };
        let mut content = original.clone();
        content.recap = Some(DailyRecap {
            summary: fact.clone(),
            topics: vec![DailyRecapTopic {
                title: "Daily review".into(),
                done: Some(fact.clone()),
                pending: Some(fact),
            }],
        });
        let validate = |value: &DailyRevisionContent, origin| {
            fixture.store.validate_daily_revision_content(
                &fixture.profile.id,
                fixture.date,
                origin,
                value,
                Some(&fixture.snapshot),
                Some(&fixture.context_snapshot),
            )
        };
        validate(&content, "structured_edit").unwrap();
        for origin in ["generated", "regenerated"] {
            validate(&content, origin).unwrap();
        }
        assert!(validate(&content, "manual").is_err());
        let mut bad = content.clone();
        bad.schema_version = 2;
        assert!(validate(&bad, "structured_edit").is_err());
        for ids in [
            vec![],
            vec!["forged".into()],
            vec![fixture.snapshot.event_ids[0].clone(); 2],
        ] {
            let mut bad = content.clone();
            bad.recap.as_mut().unwrap().summary.evidence_event_ids = ids;
            assert!(validate(&bad, "structured_edit").is_err());
        }
        for text in ["".into(), "one\ntwo".into(), "x".repeat(1001)] {
            let mut bad = content.clone();
            bad.recap.as_mut().unwrap().summary.text = text;
            assert!(validate(&bad, "structured_edit").is_err());
        }
        let mut bad = content.clone();
        bad.recap.as_mut().unwrap().topics[0].done = None;
        bad.recap.as_mut().unwrap().topics[0].pending = None;
        assert!(validate(&bad, "structured_edit").is_err());
        let mut bad = content.clone();
        bad.recap.as_mut().unwrap().topics.clear();
        assert!(validate(&bad, "structured_edit").is_err());
        let mut bad = content.clone();
        let topic = bad.recap.as_ref().unwrap().topics[0].clone();
        bad.recap.as_mut().unwrap().topics = vec![topic; 6];
        assert!(validate(&bad, "structured_edit").is_err());
        let mut bad = content.clone();
        let recap = bad.recap.as_mut().unwrap();
        recap.summary.text = "s".repeat(1000);
        let mut topic = recap.topics[0].clone();
        topic.title = "t".repeat(80);
        topic.done.as_mut().unwrap().text = "d".repeat(320);
        topic.pending.as_mut().unwrap().text = "p".repeat(320);
        recap.topics = vec![topic; 5];
        assert!(
            validate(&bad, "structured_edit")
                .unwrap_err()
                .to_string()
                .contains("total text limit")
        );
        let mut forged = serde_json::to_value(&content).unwrap();
        forged["recap"]["summary"]["source_clauses"] = serde_json::json!([]);
        assert!(serde_json::from_value::<DailyRevisionContent>(forged).is_err());
        let mut bad = content.clone();
        bad.workstreams[0].title = "Changed source".into();
        assert!(
            fixture
                .store
                .create_proposal_revision_with_context(
                    &fixture.profile.id,
                    fixture.date,
                    Some(&fixture.snapshot.id),
                    &fixture.context_snapshot.id,
                    "structured_edit",
                    &serde_json::to_value(&bad).unwrap()
                )
                .unwrap_err()
                .to_string()
                .contains("retain the existing workstreams")
        );
        let saved = fixture
            .store
            .create_proposal_revision_if_current_with_context(
                &fixture.profile.id,
                fixture.date,
                Some(&fixture.snapshot.id),
                &fixture.context_snapshot.id,
                "structured_edit",
                &serde_json::to_value(&content).unwrap(),
                &fixture.source.id,
            )
            .unwrap();
        assert!(
            fixture
                .store
                .create_proposal_revision_if_current_with_context(
                    &fixture.profile.id,
                    fixture.date,
                    Some(&fixture.snapshot.id),
                    &fixture.context_snapshot.id,
                    "structured_edit",
                    &serde_json::to_value(&content).unwrap(),
                    &fixture.source.id
                )
                .is_err()
        );
        let reopened = Store::open(fixture.store.database_path().to_owned()).unwrap();
        assert_eq!(
            reopened
                .current_proposal_revision(&fixture.profile.id, fixture.date)
                .unwrap()
                .unwrap()
                .content,
            saved.content
        );
        assert_eq!(
            reopened
                .proposal_revision(&fixture.source.id)
                .unwrap()
                .unwrap()
                .content,
            fixture.source.content
        );
        let roundtrip: DailyRevisionContent = serde_json::from_value(saved.content).unwrap();
        assert_eq!(roundtrip.workstreams, original.workstreams);
        let note = reopened
            .create_manual_daily_entry(
                &fixture.profile.id,
                fixture.date,
                "Additional owner note",
                &[],
            )
            .unwrap();
        let mut amended = roundtrip.clone();
        amended.manual_entry_ids.push(note.id);
        let amendment = reopened
            .create_proposal_revision_if_current_with_context(
                &fixture.profile.id,
                fixture.date,
                Some(&fixture.snapshot.id),
                &fixture.context_snapshot.id,
                "structured_edit",
                &serde_json::to_value(&amended).unwrap(),
                &saved.id,
            )
            .unwrap();
        let amendment: DailyRevisionContent = serde_json::from_value(amendment.content).unwrap();
        assert_eq!(amendment.recap, roundtrip.recap);
        assert_eq!(amendment.workstreams, original.workstreams);
    }

    #[test]
    fn extended_source_maps_must_be_retained_exactly_when_editing() {
        let fixture = context_comparison_fixture();
        let mut content = fixture.without_context_content.clone();
        let fact = &mut content.workstreams[0].outcome[0];
        fact.text = "界".repeat(429);
        fact.source_clauses = vec![crate::models::DailySourceClause {
            text: fact.text.clone(),
            evidence_event_id: fact.evidence_event_ids[0].clone(),
        }];
        let generated = fixture
            .store
            .create_proposal_revision(
                &fixture.profile.id,
                fixture.date,
                Some(&fixture.snapshot.id),
                "generated",
                &serde_json::to_value(&content).unwrap(),
            )
            .unwrap();
        fixture
            .store
            .create_proposal_revision(
                &fixture.profile.id,
                fixture.date,
                Some(&fixture.snapshot.id),
                "structured_edit",
                &serde_json::to_value(&content).unwrap(),
            )
            .unwrap();
        let fact = &mut content.workstreams[0].outcome[0];
        fact.text.push('!');
        fact.source_clauses[0].text.push('!');
        assert!(
            fixture
                .store
                .create_proposal_revision(
                    &fixture.profile.id,
                    fixture.date,
                    Some(&fixture.snapshot.id),
                    "structured_edit",
                    &serde_json::to_value(&content).unwrap()
                )
                .unwrap_err()
                .to_string()
                .contains("read-only")
        );
        let fact = &mut content.workstreams[0].outcome[0];
        fact.text = "Owner clarification".into();
        fact.source_clauses.clear();
        fixture
            .store
            .create_proposal_revision(
                &fixture.profile.id,
                fixture.date,
                Some(&fixture.snapshot.id),
                "structured_edit",
                &serde_json::to_value(&content).unwrap(),
            )
            .unwrap();
        assert_eq!(
            fixture
                .store
                .proposal_revision(&generated.id)
                .unwrap()
                .unwrap()
                .content["workstreams"][0]["outcome"][0]["text"],
            "界".repeat(429)
        );
    }

    #[test]
    fn structured_edits_preserve_read_only_history() {
        let fixture = context_comparison_fixture();
        let mut content = fixture.without_context_content.clone();
        let fact = content.workstreams[0].outcome[0].clone();
        content.workstreams[0]
            .reported_history
            .push(crate::models::ReportedFact {
                original_field: "outcome".into(),
                fact: DailyFact {
                    source_clauses: vec![crate::models::DailySourceClause {
                        text: fact.text.clone(),
                        evidence_event_id: fact.evidence_event_ids[0].clone(),
                    }],
                    ..fact
                },
            });
        let injected = fixture
            .store
            .create_proposal_revision(
                &fixture.profile.id,
                fixture.date,
                Some(&fixture.snapshot.id),
                "structured_edit",
                &serde_json::to_value(&content).unwrap(),
            )
            .unwrap_err();
        assert!(injected.to_string().contains("read-only"));
        assert_eq!(
            fixture
                .store
                .current_proposal_revision(&fixture.profile.id, fixture.date)
                .unwrap()
                .unwrap()
                .id,
            fixture.source.id
        );
        let generated = fixture
            .store
            .create_proposal_revision(
                &fixture.profile.id,
                fixture.date,
                Some(&fixture.snapshot.id),
                "generated",
                &serde_json::to_value(&content).unwrap(),
            )
            .unwrap();
        fixture
            .store
            .connect()
            .unwrap()
            .execute(
                "UPDATE log_events SET received_at = ?1",
                params![(Utc::now() - chrono::Duration::days(31)).to_rfc3339()],
            )
            .unwrap();
        assert_eq!(fixture.store.prune_old_events(30).unwrap(), 1);
        content.workstreams[0].title = "Owner title".into();
        fixture
            .store
            .create_generated_revision_if_current(
                &fixture.profile.id,
                fixture.date,
                Some(&fixture.snapshot.id),
                None,
                "structured_edit",
                &serde_json::to_value(&content).unwrap(),
                Some(&generated.id),
            )
            .unwrap();
        let reopened = Store::open(fixture.store.database_path().to_owned()).unwrap();
        let retained = reopened
            .current_proposal_revision(&fixture.profile.id, fixture.date)
            .unwrap()
            .unwrap();
        let retained: DailyRevisionContent = serde_json::from_value(retained.content).unwrap();
        assert_eq!(
            retained.workstreams[0].reported_history,
            content.workstreams[0].reported_history
        );
        let current = reopened
            .current_proposal_revision(&fixture.profile.id, fixture.date)
            .unwrap()
            .unwrap();
        let stale = reopened
            .create_generated_revision_if_current(
                &fixture.profile.id,
                fixture.date,
                Some(&fixture.snapshot.id),
                None,
                "structured_edit",
                &serde_json::to_value(&content).unwrap(),
                Some(&generated.id),
            )
            .unwrap_err();
        assert!(
            stale
                .to_string()
                .contains("current proposal revision changed")
        );
        for mutation in ["unknown_field", "forged_text"] {
            let mut altered = content.clone();
            let report = &mut altered.workstreams[0].reported_history[0];
            if mutation == "unknown_field" {
                report.original_field = "invented".into();
            } else {
                report.fact.text = "Forged report".into();
                report.fact.source_clauses[0].text = "Forged report".into();
            }
            assert!(
                reopened
                    .create_generated_revision_if_current(
                        &fixture.profile.id,
                        fixture.date,
                        Some(&fixture.snapshot.id),
                        None,
                        "structured_edit",
                        &serde_json::to_value(&altered).unwrap(),
                        Some(&current.id)
                    )
                    .is_err(),
                "{mutation}"
            );
            assert_eq!(
                reopened
                    .current_proposal_revision(&fixture.profile.id, fixture.date)
                    .unwrap()
                    .unwrap()
                    .id,
                current.id
            );
        }
        content.workstreams[0].reported_history.clear();
        let error = fixture
            .store
            .create_proposal_revision(
                &fixture.profile.id,
                fixture.date,
                Some(&fixture.snapshot.id),
                "structured_edit",
                &serde_json::to_value(&content).unwrap(),
            )
            .unwrap_err();
        assert!(error.to_string().contains("read-only"));
    }

    fn comparison_content(
        event_id: &str,
        title: &str,
        canonical_links: Vec<String>,
    ) -> DailyRevisionContent {
        DailyRevisionContent {
            recap: None,
            schema_version: 1,
            workstreams: vec![DailyWorkstream {
                id: "workstream:test".to_owned(),
                title: title.to_owned(),
                evidence_event_ids: vec![event_id.to_owned()],
                canonical_links,
                outcome: vec![DailyFact {
                    text: format!("{title} outcome"),
                    evidence_event_ids: vec![event_id.to_owned()],
                    source_clauses: Vec::new(),
                }],
                decision: Vec::new(),
                trade_off: Vec::new(),
                validation: Vec::new(),
                blocker: Vec::new(),
                follow_up: Vec::new(),
                activity: Vec::new(),
                reported_history: Vec::new(),
            }],
            manual_entry_ids: Vec::new(),
            open_questions: Vec::new(),
        }
    }

    fn context_comparison_fixture() -> ContextComparisonFixture {
        let store = Store::open(std::env::temp_dir().join(format!(
            "log-inbox-context-comparison-{}.sqlite3",
            Uuid::new_v4()
        )))
        .expect("store opens");
        let profile = store
            .create_pending_workspace_profile(
                "comparison-binding",
                "UTC",
                "Work Log",
                "{date}.md",
                None,
                "markdown",
            )
            .and_then(|profile| store.activate_workspace_profile(&profile.id))
            .expect("profile activates");
        let date = NaiveDate::from_ymd_opt(2026, 9, 10).unwrap();
        store
            .ensure_daily_day(date, "Work Log/2026-09-10.md", None)
            .expect("day freezes");
        let event = store
            .insert_event(LogEventInput {
                source: "codex/comparison".to_owned(),
                level: None,
                timestamp: Some("2026-09-10T12:00:00Z".parse().unwrap()),
                message: "Implemented paired context comparison".to_owned(),
                metadata: None,
                fingerprint: None,
            })
            .expect("event stores");
        let snapshot = store
            .create_evidence_snapshot(&profile.id, date, std::slice::from_ref(&event.id))
            .expect("evidence freezes");
        let canonical_link = "[[Projects/Knowledge]]";
        let context_snapshot = store
            .create_context_snapshot(
                &profile.id,
                date,
                &serde_json::json!({
                    "schema_version": 1,
                    "workstream_links": {"workstream:test": [canonical_link]},
                    "workstream_evidence": {"workstream:test": [event.id]},
                }),
            )
            .expect("context freezes");
        let context_content = comparison_content(
            snapshot.event_ids.first().unwrap(),
            "Knowledge-linked",
            vec![canonical_link.to_owned()],
        );
        let without_context_content = comparison_content(
            snapshot.event_ids.first().unwrap(),
            "Evidence-only",
            Vec::new(),
        );
        let source = store
            .create_proposal_revision_with_context(
                &profile.id,
                date,
                Some(&snapshot.id),
                &context_snapshot.id,
                "generated",
                &serde_json::to_value(&context_content).unwrap(),
            )
            .expect("source revision stores");
        ContextComparisonFixture {
            store,
            profile,
            date,
            snapshot,
            context_snapshot,
            source,
            context_content,
            without_context_content,
        }
    }

    fn create_fixture_comparison(fixture: &ContextComparisonFixture) -> ContextComparison {
        fixture
            .store
            .create_context_comparison(
                &fixture.profile.id,
                fixture.date,
                &fixture.source.id,
                &fixture.context_content,
                &fixture.without_context_content,
                &"a".repeat(64),
                &"b".repeat(64),
            )
            .expect("comparison creates")
    }

    #[test]
    fn comparison_provenance_promotes_atomically_with_either_arm() {
        for arm in ["a", "b"] {
            let fixture = context_comparison_fixture();
            let provenance = serde_json::json!({"provider":"Comparison provider","model":"second","fingerprint":"a".repeat(64)});
            let comparison = fixture
                .store
                .create_context_comparison_with_provenance(
                    &fixture.profile.id,
                    fixture.date,
                    &fixture.source.id,
                    &fixture.context_content,
                    &fixture.without_context_content,
                    &"a".repeat(64),
                    &"b".repeat(64),
                    &provenance,
                )
                .unwrap();
            assert_eq!(
                fixture
                    .store
                    .generation_comparison_provenance(&comparison.id)
                    .unwrap(),
                Some(provenance.clone())
            );
            let decided = fixture
                .store
                .decide_context_comparison(
                    &comparison.id,
                    &fixture.source.id,
                    arm,
                    "same",
                    "same",
                    None,
                )
                .unwrap();
            let revision = decided.decision.unwrap().promoted_revision_id;
            assert_eq!(
                fixture
                    .store
                    .generation_revision_provenance(&revision)
                    .unwrap(),
                Some(provenance)
            );
        }
    }
    #[test]
    fn context_comparison_creation_is_blind_immutable_and_idempotent() {
        let fixture = context_comparison_fixture();
        let comparison = create_fixture_comparison(&fixture);
        assert_eq!(comparison.state, "open");
        assert_eq!(comparison.arm_a_kind, None);
        assert_eq!(comparison.decision, None);
        assert_eq!(comparison.snapshot_id, fixture.snapshot.id);
        assert_eq!(comparison.context_snapshot_id, fixture.context_snapshot.id);
        assert!(
            (comparison.arm_a_content == fixture.context_content
                && comparison.arm_b_content == fixture.without_context_content)
                || (comparison.arm_a_content == fixture.without_context_content
                    && comparison.arm_b_content == fixture.context_content)
        );
        assert_eq!(
            fixture
                .store
                .context_comparison_for_revision(&fixture.source.id)
                .unwrap(),
            Some(comparison.clone())
        );
        assert_eq!(create_fixture_comparison(&fixture), comparison);
        assert!(
            fixture
                .store
                .create_context_comparison(
                    &fixture.profile.id,
                    fixture.date,
                    &fixture.source.id,
                    &fixture.context_content,
                    &fixture.without_context_content,
                    &"c".repeat(64),
                    &"b".repeat(64),
                )
                .unwrap_err()
                .to_string()
                .contains("different immutable inputs")
        );
        assert!(
            fixture
                .store
                .connect()
                .unwrap()
                .execute(
                    "UPDATE context_comparisons SET arm_a_content_json = '{}' WHERE id = ?1",
                    params![comparison.id],
                )
                .is_err()
        );
    }

    #[test]
    fn deciding_context_comparison_promotes_exact_selected_arm_once() {
        for select_context in [true, false] {
            let fixture = context_comparison_fixture();
            let comparison = create_fixture_comparison(&fixture);
            let selected_arm =
                if (comparison.arm_a_content == fixture.context_content) == select_context {
                    "a"
                } else {
                    "b"
                };
            let selected_content = if select_context {
                &fixture.context_content
            } else {
                &fixture.without_context_content
            };
            let decided = fixture
                .store
                .decide_context_comparison(
                    &comparison.id,
                    &fixture.source.id,
                    selected_arm,
                    "a",
                    "same",
                    Some("  blind preference  "),
                )
                .expect("decision promotes selected arm");
            assert_eq!(decided.state, "decided");
            assert!(decided.arm_a_kind.is_some());
            let decision = decided.decision.expect("decision is exposed");
            assert_eq!(decision.selected_arm, selected_arm);
            assert_eq!(decision.usefulness, "a");
            assert_eq!(decision.less_editing, "same");
            assert_eq!(decision.note.as_deref(), Some("blind preference"));
            let promoted = fixture
                .store
                .proposal_revision(&decision.promoted_revision_id)
                .unwrap()
                .expect("promoted revision remains");
            assert_eq!(promoted.origin, "regenerated");
            assert_eq!(promoted.snapshot_id, Some(fixture.snapshot.id.clone()));
            assert_eq!(
                promoted.content,
                serde_json::to_value(selected_content).unwrap()
            );
            assert_eq!(
                fixture
                    .store
                    .proposal_context_snapshot(&promoted.id)
                    .unwrap()
                    .is_some(),
                select_context
            );
            assert_eq!(
                fixture
                    .store
                    .daily_day(&fixture.profile.id, fixture.date)
                    .unwrap()
                    .unwrap()
                    .current_revision_id
                    .as_deref(),
                Some(promoted.id.as_str())
            );
            assert!(
                fixture
                    .store
                    .proposal_revision(&fixture.source.id)
                    .unwrap()
                    .is_some()
            );
            assert!(
                fixture
                    .store
                    .decide_context_comparison(
                        &comparison.id,
                        &fixture.source.id,
                        selected_arm,
                        "b",
                        "neither",
                        None,
                    )
                    .unwrap_err()
                    .to_string()
                    .contains("already decided")
            );
        }
    }

    #[test]
    fn context_comparison_rejects_stale_sources_and_invalid_decisions() {
        let fixture = context_comparison_fixture();
        let mut unauthorized_context = fixture.context_content.clone();
        unauthorized_context.workstreams[0].canonical_links = vec!["[[Projects/Other]]".to_owned()];
        assert!(
            fixture
                .store
                .create_context_comparison(
                    &fixture.profile.id,
                    fixture.date,
                    &fixture.source.id,
                    &unauthorized_context,
                    &fixture.without_context_content,
                    &"a".repeat(64),
                    &"b".repeat(64),
                )
                .unwrap_err()
                .to_string()
                .contains("not authorized")
        );
        let mut linked_without_context = fixture.without_context_content.clone();
        linked_without_context.workstreams[0].canonical_links =
            vec!["[[Projects/Knowledge]]".to_owned()];
        assert!(
            fixture
                .store
                .create_context_comparison(
                    &fixture.profile.id,
                    fixture.date,
                    &fixture.source.id,
                    &fixture.context_content,
                    &linked_without_context,
                    &"a".repeat(64),
                    &"b".repeat(64),
                )
                .unwrap_err()
                .to_string()
                .contains("not authorized")
        );
        let comparison = create_fixture_comparison(&fixture);
        assert!(
            fixture
                .store
                .decide_context_comparison(
                    &comparison.id,
                    &fixture.source.id,
                    "a",
                    "winner",
                    "same",
                    None,
                )
                .is_err()
        );
        assert!(
            fixture
                .store
                .decide_context_comparison(
                    &comparison.id,
                    &fixture.source.id,
                    "a",
                    "same",
                    "neither",
                    Some(&"x".repeat(301)),
                )
                .is_err()
        );
        fixture
            .store
            .create_proposal_revision_with_context(
                &fixture.profile.id,
                fixture.date,
                Some(&fixture.snapshot.id),
                &fixture.context_snapshot.id,
                "regenerated",
                &serde_json::to_value(&fixture.context_content).unwrap(),
            )
            .expect("newer current revision stores");
        assert!(
            fixture
                .store
                .decide_context_comparison(
                    &comparison.id,
                    &fixture.source.id,
                    "a",
                    "same",
                    "neither",
                    None,
                )
                .unwrap_err()
                .to_string()
                .contains("current proposal revision changed")
        );
        assert_eq!(
            fixture
                .store
                .connect()
                .unwrap()
                .query_row(
                    "SELECT COUNT(*) FROM proposal_revisions WHERE workspace_id = ?1 AND local_date = ?2",
                    params![fixture.profile.id, fixture.date.to_string()],
                    |row| row.get::<_, u64>(0),
                )
                .unwrap(),
            2
        );
    }

    #[test]
    fn context_comparison_requires_current_freshness_for_create_and_decide() {
        let fixture = context_comparison_fixture();
        fixture
            .store
            .connect()
            .unwrap()
            .execute(
                "UPDATE daily_days SET freshness = 'update_available' WHERE workspace_id = ?1 AND local_date = ?2",
                params![fixture.profile.id, fixture.date.to_string()],
            )
            .unwrap();
        assert!(
            fixture
                .store
                .create_context_comparison(
                    &fixture.profile.id,
                    fixture.date,
                    &fixture.source.id,
                    &fixture.context_content,
                    &fixture.without_context_content,
                    &"a".repeat(64),
                    &"b".repeat(64),
                )
                .unwrap_err()
                .to_string()
                .contains("not eligible")
        );
        fixture
            .store
            .connect()
            .unwrap()
            .execute(
                "UPDATE daily_days SET freshness = 'current' WHERE workspace_id = ?1 AND local_date = ?2",
                params![fixture.profile.id, fixture.date.to_string()],
            )
            .unwrap();
        let comparison = create_fixture_comparison(&fixture);
        fixture
            .store
            .connect()
            .unwrap()
            .execute(
                "UPDATE daily_days SET freshness = 'update_available' WHERE workspace_id = ?1 AND local_date = ?2",
                params![fixture.profile.id, fixture.date.to_string()],
            )
            .unwrap();
        assert!(
            fixture
                .store
                .decide_context_comparison(
                    &comparison.id,
                    &fixture.source.id,
                    "a",
                    "same",
                    "same",
                    None,
                )
                .unwrap_err()
                .to_string()
                .contains("no longer eligible")
        );
        assert_eq!(
            fixture
                .store
                .connect()
                .unwrap()
                .query_row(
                    "SELECT COUNT(*) FROM proposal_revisions WHERE workspace_id = ?1 AND local_date = ?2",
                    params![fixture.profile.id, fixture.date.to_string()],
                    |row| row.get::<_, u64>(0),
                )
                .unwrap(),
            1
        );
    }

    #[test]
    fn saves_automation_settings_optimistically_and_claims_schedule_runs_once() {
        let store = Store::open(std::env::temp_dir().join(format!(
            "log-inbox-daily-automation-{}.sqlite3",
            Uuid::new_v4()
        )))
        .expect("store opens");
        let profile = store
            .create_pending_workspace_profile(
                "automation-binding",
                "Europe/Stockholm",
                "Work Log",
                "{date}.md",
                None,
                "markdown",
            )
            .and_then(|profile| store.activate_workspace_profile(&profile.id))
            .expect("profile activates");

        let defaults = store
            .daily_automation_settings(&profile.id)
            .expect("defaults resolve");
        assert!(!defaults.enabled);
        assert_eq!(defaults.generation_time, "00:15");
        assert_eq!(defaults.catch_up_days, 7);

        let saved = store
            .save_daily_automation_settings(&profile.id, false, "06:45", 14, 30, 45, 60, None)
            .expect("settings save");
        assert!(!saved.enabled);
        assert_eq!(saved.generation_time, "06:45");
        assert!(
            store
                .save_daily_automation_settings(&profile.id, true, "00:15", 7, 30, 30, 30, None,)
                .unwrap_err()
                .to_string()
                .contains("expected automation settings revision")
        );

        let date = NaiveDate::from_ymd_opt(2026, 9, 8).unwrap();
        let now = Utc::now();
        store
            .enqueue_daily_schedule_run(
                &profile.id,
                date,
                now,
                "Europe/Stockholm",
                &saved.updated_at.to_rfc3339(),
            )
            .expect("run enqueues");
        let claimed = store
            .claim_daily_schedule_run(&profile.id, date, now)
            .expect("claim succeeds")
            .expect("run claims");
        assert_eq!(claimed.state, "claimed");
        assert_eq!(claimed.attempts, 1);
        assert_eq!(claimed.scheduled_at, now);
        assert_eq!(claimed.timezone, "Europe/Stockholm");
        let claim_token = claimed.claim_token.clone().expect("claim token exists");
        assert!(
            store
                .finish_daily_schedule_run(&profile.id, date, "stale-claim-token", None, now,)
                .unwrap_err()
                .to_string()
                .contains("not claimed")
        );
        assert!(
            store
                .claim_daily_schedule_run(&profile.id, date, now)
                .expect("second claim is safe")
                .is_none()
        );
        let failed = store
            .finish_daily_schedule_run(
                &profile.id,
                date,
                &claim_token,
                Some("model unavailable"),
                now,
            )
            .expect("failure records");
        assert_eq!(failed.state, "failed");
        assert_eq!(failed.last_error.as_deref(), Some("model unavailable"));
        assert!(
            store
                .claim_daily_schedule_run(&profile.id, date, now)
                .expect("backoff applies")
                .is_none()
        );
    }

    #[test]
    fn owner_notes_of_the_day_feed_a_manual_only_draft() {
        use crate::manual_entry::{ParsedEntry, parse_line_with};
        let store = Store::open(
            std::env::temp_dir().join(format!("log-inbox-owner-notes-{}.sqlite3", Uuid::new_v4())),
        )
        .expect("store opens");
        let profile = store
            .create_pending_workspace_profile(
                "daily-binding",
                "Europe/Stockholm",
                "Work Log",
                "{date}.md",
                None,
                "markdown",
            )
            .expect("profile stores");
        let profile = store.activate_workspace_profile(&profile.id).unwrap();
        let date = NaiveDate::from_ymd_opt(2026, 3, 29).unwrap();
        store
            .ensure_daily_day(date, "Work Log/2026-03-29.md", None)
            .unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 12, 4).unwrap();
        let timed: ParsedEntry = parse_line_with(
            "[Sweet CRM › Onboarding] customer call 45m",
            today,
            Some(date),
            false,
        )
        .unwrap();
        let note = parse_line_with("[Sweet CRM] pricing idea", today, Some(date), false).unwrap();
        assert_eq!(note.minutes, None);
        let other_day = parse_line_with("elsewhere", today, Some(today), false).unwrap();
        let timed_event = store
            .add_manual_entry(&profile.id, &profile.timezone, &timed)
            .unwrap();
        let note_event = store
            .add_manual_entry(&profile.id, &profile.timezone, &note)
            .unwrap();
        store
            .add_manual_entry(&profile.id, &profile.timezone, &other_day)
            .unwrap();
        assert!(note_event.metadata.get("manual_minutes").is_none());

        let entries = store.manual_daily_entries(&profile.id, date).unwrap();
        assert_eq!(
            entries.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
            [timed_event.id.as_str(), note_event.id.as_str()]
        );
        assert_eq!(
            entries[0].text,
            "customer call (Sweet CRM › Onboarding, 45m)"
        );
        // An older quick-add without `manual_date` falls back to its local day.
        let mut legacy = parse_line_with("legacy call 30m", today, Some(date), false).unwrap();
        legacy.minutes = Some(30);
        let legacy_event = store
            .add_manual_entry(&profile.id, &profile.timezone, &legacy)
            .unwrap();
        let conn = store.connect().unwrap();
        conn.execute(
            "UPDATE log_events SET metadata_json = json_remove(metadata_json, '$.manual_date') WHERE id = ?1",
            params![legacy_event.id],
        )
        .unwrap();
        drop(conn);
        let ids = store
            .manual_daily_entries(&profile.id, date)
            .unwrap()
            .into_iter()
            .map(|e| e.id)
            .collect::<Vec<_>>();
        assert!(ids.contains(&legacy_event.id));
        assert!(store.delete_manual_entry(&legacy_event.id).unwrap());
        // A day with only owner notes can store a manual-only draft.
        store
            .create_proposal_revision(
                &profile.id,
                date,
                None,
                "manual",
                &serde_json::json!({
                    "schema_version": 1,
                    "manual_entry_ids": [timed_event.id, note_event.id],
                    "workstreams": []
                }),
            )
            .expect("owner notes make a manual-only revision");
        // Removing a note takes it out of the day again.
        assert!(store.delete_manual_entry(&note_event.id).unwrap());
        assert_eq!(
            store.manual_daily_entries(&profile.id, date).unwrap().len(),
            1
        );
    }

    #[test]
    fn keeps_days_snapshots_and_revisions_immutable() {
        let store = Store::open(
            std::env::temp_dir().join(format!("log-inbox-daily-domain-{}.sqlite3", Uuid::new_v4())),
        )
        .expect("store opens");
        let profile = store
            .create_pending_workspace_profile(
                "daily-binding",
                "Europe/Stockholm",
                "Work Log",
                "{date}.md",
                None,
                "markdown",
            )
            .expect("profile stores");
        let profile = store
            .activate_workspace_profile(&profile.id)
            .expect("profile activates");
        let date = NaiveDate::from_ymd_opt(2026, 3, 29).expect("date");
        let day = store
            .ensure_daily_day(date, "Work Log/2026-03-29.md", None)
            .expect("day stores");
        let frozen = store
            .ensure_daily_day(date, "Other/ignored.md", Some("ignored"))
            .expect("existing day resolves");
        assert_eq!(frozen.destination_path, day.destination_path);
        assert_eq!(day.end_utc - day.start_utc, chrono::Duration::hours(23));
        let writer = store.connect().unwrap();
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        writer
            .execute("UPDATE daily_days SET updated_at = updated_at", [])
            .unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(100));
            writer.execute_batch("COMMIT").unwrap();
        });
        let frozen = store.freeze_daily_template(
            &profile.id,
            date,
            Some(("Templates/Daily.md", b"# Daily template\n")),
        );
        release.join().unwrap();
        let frozen =
            frozen.expect("template waits for a concurrent writer instead of failing an upgrade");
        let template_hash = digest(b"# Daily template\n");
        assert_eq!(
            frozen.template_revision.as_deref(),
            Some(template_hash.as_str())
        );
        let snapshot = store
            .daily_template_snapshot(&profile.id, date)
            .unwrap()
            .unwrap();
        assert_eq!(snapshot.template_path, "Templates/Daily.md");
        assert_eq!(snapshot.content, b"# Daily template\n");
        store
            .freeze_daily_template(
                &profile.id,
                date,
                Some(("Templates/Daily.md", b"# Daily template\n")),
            )
            .expect("same template freeze is idempotent");
        assert!(
            store
                .freeze_daily_template(
                    &profile.id,
                    date,
                    Some(("Templates/Daily.md", b"# Changed\n")),
                )
                .unwrap_err()
                .to_string()
                .contains("already frozen")
        );
        let no_template_date = NaiveDate::from_ymd_opt(2026, 3, 30).unwrap();
        store
            .ensure_daily_day(no_template_date, "Work Log/2026-03-30.md", None)
            .unwrap();
        let no_template = store
            .freeze_daily_template(&profile.id, no_template_date, None)
            .unwrap();
        assert_eq!(no_template.template_revision.as_deref(), Some("none"));
        assert!(
            store
                .daily_template_snapshot(&profile.id, no_template_date)
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .create_manual_daily_entry(
                    &profile.id,
                    date,
                    "Invalid reference",
                    &["javascript:alert(1)".to_owned()],
                )
                .is_err()
        );
        let manual = store
            .create_manual_daily_entry(
                &profile.id,
                date,
                "Recorded the reviewed trade-off.",
                &["https://example.test/decisions/42".to_owned()],
            )
            .expect("manual entry stores");
        assert_eq!(manual.text, "Recorded the reviewed trade-off.");
        let manual_entries = store
            .manual_daily_entries(&profile.id, date)
            .expect("manual entries read");
        assert_eq!(manual_entries.len(), 1);
        assert_eq!(manual_entries[0], manual);
        let manual_revision = store
            .create_proposal_revision(
                &profile.id,
                date,
                None,
                "manual",
                &serde_json::json!({
                    "schema_version": 1,
                    "manual_entry_ids": [manual.id],
                    "workstreams": []
                }),
            )
            .expect("manual revision stores");
        assert_eq!(manual_revision.origin, "manual");

        let first = store
            .insert_event(LogEventInput {
                source: "codex/test".to_owned(),
                level: None,
                timestamp: Some(day.start_utc + chrono::Duration::hours(1)),
                message: "Decision: keep review before apply.".to_owned(),
                metadata: None,
                fingerprint: None,
            })
            .expect("first event stores");
        let second = store
            .insert_event(LogEventInput {
                source: "codex/test".to_owned(),
                level: None,
                timestamp: Some(day.start_utc + chrono::Duration::hours(2)),
                message: "Validation passed.".to_owned(),
                metadata: None,
                fingerprint: None,
            })
            .expect("second event stores");
        let event_ids = vec![first.id, second.id];
        let outside = store
            .insert_event(LogEventInput {
                source: "codex/test".to_owned(),
                level: None,
                timestamp: Some(day.end_utc),
                message: "This belongs to the next day.".to_owned(),
                metadata: None,
                fingerprint: None,
            })
            .expect("outside event stores");
        assert!(
            store
                .create_evidence_snapshot(&profile.id, date, &[outside.id])
                .unwrap_err()
                .to_string()
                .contains("outside the frozen daily boundary")
        );
        let snapshot = store
            .create_evidence_snapshot(&profile.id, date, &event_ids)
            .expect("snapshot stores");
        assert!(
            store
                .create_proposal_revision(
                    &profile.id,
                    date,
                    Some(&snapshot.id),
                    "generated",
                    &serde_json::json!({
                        "schema_version": 1,
                        "workstreams": []
                    }),
                )
                .unwrap_err()
                .to_string()
                .contains("requires a workstream")
        );
        let repeated = store
            .create_evidence_snapshot(&profile.id, date, &event_ids)
            .expect("snapshot is idempotent");
        assert_eq!(repeated.id, snapshot.id);
        store
            .mark_reviewed(&event_ids, "Daily note", "owner")
            .expect("review state changes");
        let after_review = store
            .create_evidence_snapshot(&profile.id, date, &event_ids)
            .expect("derived review state does not alter snapshot identity");
        assert_eq!(after_review.id, snapshot.id);
        store
            .set_daily_generation_status(&profile.id, date, "failed")
            .expect("generation failure records");
        assert_eq!(
            store
                .daily_day(&profile.id, date)
                .unwrap()
                .unwrap()
                .generation_status,
            "failed"
        );
        store
            .connect()
            .unwrap()
            .execute(
                "UPDATE log_events SET received_at = ?1 WHERE id = ?2",
                params![
                    (Utc::now() - chrono::Duration::days(31)).to_rfc3339(),
                    event_ids[0]
                ],
            )
            .expect("snapshotted evidence ages");
        assert_eq!(store.prune_old_events(30).expect("retention runs"), 1);
        assert!(
            store.get_events_by_ids(&event_ids[..1]).is_err(),
            "raw evidence expires independently of its immutable snapshot identity"
        );
        store
            .decide_snapshot_evidence(&snapshot.id, &event_ids[0], "include", None, "owner", None)
            .expect("evidence decision stores");
        assert!(
            store
                .decide_snapshot_evidence(
                    &snapshot.id,
                    &event_ids[1],
                    "duplicate_of",
                    Some(&event_ids[1]),
                    "owner",
                    None,
                )
                .unwrap_err()
                .to_string()
                .contains("cannot refer to itself")
        );
        store
            .decide_snapshot_evidence(
                &snapshot.id,
                &event_ids[1],
                "duplicate_of",
                Some(&event_ids[0]),
                "owner",
                Some("Same validation evidence"),
            )
            .expect("related decision stores");
        let decisions = store
            .snapshot_evidence(&snapshot.id)
            .expect("snapshot decisions read");
        assert_eq!(decisions[0].disposition.as_deref(), Some("include"));
        assert_eq!(decisions[1].disposition.as_deref(), Some("duplicate_of"));
        store
            .reopen_snapshot_evidence(&snapshot.id, &event_ids[1])
            .expect("evidence reopens");
        assert!(
            store.snapshot_evidence(&snapshot.id).unwrap()[1]
                .disposition
                .is_none()
        );
        store
            .decide_snapshot_evidence_batch(
                &snapshot.id,
                &[
                    (event_ids[0].clone(), "omit".to_owned()),
                    (event_ids[1].clone(), "include".to_owned()),
                ],
                "owner",
            )
            .expect("bulk evidence decisions store atomically");
        let bulk_decisions = store.snapshot_evidence(&snapshot.id).unwrap();
        assert_eq!(bulk_decisions[0].disposition.as_deref(), Some("omit"));
        assert_eq!(bulk_decisions[1].disposition.as_deref(), Some("include"));
        assert!(
            store
                .decide_snapshot_evidence_batch(
                    &snapshot.id,
                    &[
                        (event_ids[0].clone(), "include".to_owned()),
                        ("missing-event".to_owned(), "omit".to_owned()),
                    ],
                    "owner",
                )
                .is_err()
        );
        assert_eq!(
            store.snapshot_evidence(&snapshot.id).unwrap()[0]
                .disposition
                .as_deref(),
            Some("omit"),
            "a rejected batch rolls back every decision"
        );

        let first_revision = store
            .create_proposal_revision(
                &profile.id,
                date,
                Some(&snapshot.id),
                "generated",
                &serde_json::json!({
                    "schema_version": 1,
                    "manual_entry_ids": [manual.id],
                    "workstreams": [{
                        "id": "task:test",
                        "title": "Daily domain",
                        "evidence_event_ids": event_ids,
                        "decision": [{
                            "text": "Kept review before apply.",
                            "evidence_event_ids": [event_ids[0]]
                        }],
                        "validation": [{
                            "text": "Validation passed.",
                            "evidence_event_ids": [event_ids[1]]
                        }]
                    }]
                }),
            )
            .expect("first revision stores");
        let edited = store
            .create_proposal_revision_if_current(
                &profile.id,
                date,
                Some(&snapshot.id),
                "structured_edit",
                &serde_json::json!({
                    "schema_version": 1,
                    "manual_entry_ids": [manual.id],
                    "workstreams": [{
                        "id": "task:test",
                        "title": "Daily domain",
                        "evidence_event_ids": event_ids,
                        "outcome": [{
                            "text": "Reviewed the immutable daily domain.",
                            "evidence_event_ids": event_ids
                        }]
                    }]
                }),
                &first_revision.id,
            )
            .expect("edited revision stores");
        assert!(
            store
                .create_proposal_revision_if_current(
                    &profile.id,
                    date,
                    Some(&snapshot.id),
                    "structured_edit",
                    &edited.content,
                    &first_revision.id,
                )
                .unwrap_err()
                .to_string()
                .contains("current proposal revision changed")
        );
        assert_eq!(first_revision.revision_number, 2);
        assert_eq!(edited.revision_number, 3);
        assert_eq!(
            store
                .daily_day(&profile.id, date)
                .expect("day reads")
                .expect("day exists")
                .current_revision_id,
            Some(edited.id)
        );
    }

    #[test]
    fn deleting_a_manual_entry_hides_it_and_stales_the_current_revision() {
        let store = Store::open(std::env::temp_dir().join(format!(
            "log-inbox-manual-delete-{}.sqlite3",
            Uuid::new_v4()
        )))
        .unwrap();
        let profile = store
            .create_pending_workspace_profile(
                "manual-delete-binding",
                "UTC",
                "Work Log",
                "{date}.md",
                None,
                "markdown",
            )
            .unwrap();
        let profile = store.activate_workspace_profile(&profile.id).unwrap();
        let date = NaiveDate::from_ymd_opt(2026, 9, 11).unwrap();
        store
            .ensure_daily_day(date, "Work Log/2026-09-11.md", None)
            .unwrap();
        let manual = store
            .create_manual_daily_entry(&profile.id, date, "Remove this note.", &[])
            .unwrap();
        store
            .create_proposal_revision(
                &profile.id,
                date,
                None,
                "manual",
                &serde_json::json!({
                    "schema_version": 1,
                    "manual_entry_ids": [manual.id],
                    "workstreams": []
                }),
            )
            .unwrap();

        store
            .delete_manual_daily_entry(&profile.id, date, &manual.id)
            .unwrap();

        assert!(
            store
                .manual_daily_entries(&profile.id, date)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            store
                .daily_day(&profile.id, date)
                .unwrap()
                .unwrap()
                .freshness,
            "update_available"
        );
        assert!(
            store
                .delete_manual_daily_entry(&profile.id, date, &manual.id)
                .is_err()
        );
    }

    #[test]
    fn retries_only_schedule_runs_blocked_by_the_completed_migration() {
        let store = Store::open(std::env::temp_dir().join(format!(
            "log-inbox-migration-retry-{}.sqlite3",
            Uuid::new_v4()
        )))
        .unwrap();
        let profile = store
            .create_pending_workspace_profile(
                "migration-retry-binding",
                "UTC",
                "Work Log",
                "{date}.md",
                None,
                "markdown",
            )
            .unwrap();
        let profile = store.activate_workspace_profile(&profile.id).unwrap();
        let now = Utc::now();
        let date = NaiveDate::from_ymd_opt(2026, 9, 10).unwrap();
        let run = store
            .enqueue_daily_schedule_run(&profile.id, date, now, "UTC", "settings")
            .unwrap();
        let claimed = store
            .claim_daily_schedule_run(&profile.id, date, now)
            .unwrap()
            .unwrap();
        store
            .finish_daily_schedule_run(
                &profile.id,
                date,
                claimed.claim_token.as_deref().unwrap(),
                Some("migration gate"),
                now,
            )
            .unwrap();

        assert_eq!(
            store
                .retry_failed_daily_schedule_runs(&profile.id, "migration gate", now)
                .unwrap(),
            1
        );
        let retried = store
            .daily_schedule_runs(&profile.id, 10)
            .unwrap()
            .into_iter()
            .find(|candidate| candidate.local_date == run.local_date)
            .unwrap();
        assert_eq!(retried.state, "pending");
        assert_eq!(retried.attempts, 0);
        assert!(retried.last_error.is_none());
    }

    #[test]
    fn raw_retention_preserves_snapshot_identity_and_clears_its_live_reference() {
        let store = Store::open(std::env::temp_dir().join(format!(
            "log-inbox-snapshot-retention-{}.sqlite3",
            Uuid::new_v4()
        )))
        .expect("store opens");
        let profile = store
            .create_pending_workspace_profile(
                "retention-binding",
                "UTC",
                "Work Log",
                "{date}.md",
                None,
                "markdown",
            )
            .expect("profile stores");
        let profile = store
            .activate_workspace_profile(&profile.id)
            .expect("profile activates");
        let date = NaiveDate::from_ymd_opt(2026, 9, 9).unwrap();
        store
            .ensure_daily_day(date, "Work Log/2026-09-09.md", None)
            .expect("day freezes");
        let event = store
            .insert_event(LogEventInput {
                source: "codex/test".to_owned(),
                level: Some("info".to_owned()),
                timestamp: Some("2026-09-09T12:00:00Z".parse().unwrap()),
                message: "retained snapshot evidence".to_owned(),
                metadata: None,
                fingerprint: None,
            })
            .expect("event stores");
        let snapshot = store
            .create_evidence_snapshot(&profile.id, date, std::slice::from_ref(&event.id))
            .expect("snapshot stores");
        store
            .connect()
            .unwrap()
            .execute(
                "UPDATE log_events SET received_at = ?1 WHERE id = ?2",
                params![
                    (Utc::now() - chrono::Duration::days(31)).to_rfc3339(),
                    event.id
                ],
            )
            .expect("event ages");

        assert_eq!(store.prune_old_events(30).expect("retention runs"), 1);
        let evidence = store
            .snapshot_evidence(&snapshot.id)
            .expect("snapshot evidence remains");
        assert_eq!(evidence.len(), 1);
        assert_eq!(evidence[0].event_id, event.id);
        assert!(!evidence[0].available);
        let live_event_id: Option<String> = store
            .connect()
            .unwrap()
            .query_row(
                "SELECT live_event_id FROM evidence_snapshot_events WHERE snapshot_id = ?1 AND event_id = ?2",
                params![snapshot.id, event.id],
                |row| row.get(0),
            )
            .expect("live reference reads");
        assert_eq!(live_event_id, None);
    }

    #[test]
    fn late_evidence_marks_a_reviewed_day_stale_and_a_new_revision_resets_it() {
        let store = Store::open(std::env::temp_dir().join(format!(
            "log-inbox-daily-freshness-{}.sqlite3",
            Uuid::new_v4()
        )))
        .expect("store opens");
        let profile = store
            .create_pending_workspace_profile(
                "freshness-binding",
                "UTC",
                "Work Log",
                "{date}.md",
                None,
                "markdown",
            )
            .and_then(|profile| store.activate_workspace_profile(&profile.id))
            .expect("profile activates");
        let date = NaiveDate::from_ymd_opt(2026, 9, 9).unwrap();
        store
            .ensure_daily_day(date, "Work Log/2026-09-09.md", None)
            .expect("day freezes");
        let revision = store
            .create_proposal_revision(
                &profile.id,
                date,
                None,
                "advanced_markdown",
                &serde_json::json!("Reviewed Daily"),
            )
            .expect("revision stores");

        let late = store
            .insert_event(LogEventInput {
                source: "codex/test".to_owned(),
                level: Some("info".to_owned()),
                timestamp: Some("2026-09-09T12:00:00Z".parse().unwrap()),
                message: "late automated evidence".to_owned(),
                metadata: None,
                fingerprint: None,
            })
            .expect("late evidence stores");
        assert_eq!(
            store
                .daily_day(&profile.id, date)
                .unwrap()
                .unwrap()
                .freshness,
            "update_available"
        );
        let deferral = store
            .defer_daily_evidence(&profile.id, date, &revision.id, &late.id)
            .expect("late evidence can be explicitly deferred");
        assert!(deferral.available);
        assert_eq!(
            store
                .daily_overview_facts(&profile.id, "UTC", &[date])
                .unwrap()[0]
                .new_evidence_count,
            0
        );
        store
            .reopen_deferred_daily_evidence(&profile.id, date, &revision.id, &late.id)
            .expect("deferral reopens");
        assert_eq!(
            store
                .daily_overview_facts(&profile.id, "UTC", &[date])
                .unwrap()[0]
                .new_evidence_count,
            1
        );
        store
            .defer_daily_evidence(&profile.id, date, &revision.id, &late.id)
            .expect("deferral can be restored");

        store
            .create_manual_daily_entry(&profile.id, date, "Late manual note", &[])
            .expect("manual evidence stores");
        store
            .create_proposal_revision(
                &profile.id,
                date,
                None,
                "advanced_markdown",
                &serde_json::json!("Updated Daily"),
            )
            .expect("replacement revision stores");
        assert!(
            store
                .active_daily_evidence_deferrals(&profile.id, date, &revision.id)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            store
                .daily_day(&profile.id, date)
                .unwrap()
                .unwrap()
                .freshness,
            "current"
        );
    }

    fn freshness_fixture(name: &str) -> (Store, String, NaiveDate) {
        let store = Store::open(
            std::env::temp_dir().join(format!("log-inbox-daily-{name}-{}.sqlite3", Uuid::new_v4())),
        )
        .expect("store opens");
        let profile = store
            .create_pending_workspace_profile(
                name,
                "UTC",
                "Work Log",
                "{date}.md",
                None,
                "markdown",
            )
            .and_then(|profile| store.activate_workspace_profile(&profile.id))
            .expect("profile activates");
        let date = NaiveDate::from_ymd_opt(2026, 12, 4).unwrap();
        store
            .ensure_daily_day(date, "Work Log/2026-12-04.md", None)
            .expect("day freezes");
        (store, profile.id, date)
    }

    fn event_at(store: &Store, source: &str, message: &str) -> crate::models::StoredLogEvent {
        store
            .insert_event(LogEventInput {
                source: source.to_owned(),
                level: Some("info".to_owned()),
                timestamp: Some("2026-12-04T12:00:00Z".parse().unwrap()),
                message: message.to_owned(),
                metadata: None,
                fingerprint: None,
            })
            .expect("event stores")
    }

    #[test]
    fn owner_notes_are_never_counted_as_new_activity() {
        let (store, workspace, date) = freshness_fixture("owner-note-freshness");
        store
            .create_proposal_revision(
                &workspace,
                date,
                None,
                "advanced_markdown",
                &serde_json::json!("Reviewed Daily"),
            )
            .expect("revision stores");
        event_at(
            &store,
            MANUAL_SOURCE,
            "Creating the space for knowledge base.",
        );
        let facts = &store
            .daily_overview_facts(&workspace, "UTC", &[date])
            .unwrap()[0];
        assert_eq!(facts.new_evidence_count, 0, "a note is not new activity");
        assert_eq!(facts.event_count, 0, "a note is not an agent report");

        event_at(&store, "codex/test", "agent update");
        assert_eq!(
            store
                .daily_overview_facts(&workspace, "UTC", &[date])
                .unwrap()[0]
                .new_evidence_count,
            1
        );
    }

    #[test]
    fn review_projection_preserves_included_source_clauses_and_upgrade_is_concurrent() {
        let (store, workspace, date) = freshness_fixture("review-projection-upgrade");
        let a = event_at(&store, "codex/test", "Synthetic included source");
        let b = event_at(&store, "codex/test", "Synthetic omitted source");
        let snapshot = store
            .create_evidence_snapshot(&workspace, date, &[a.id.clone(), b.id.clone()])
            .unwrap();
        let fact = serde_json::json!({"text":"Included work; omitted work","evidence_event_ids":[a.id,b.id],"source_clauses":[{"text":"Included work","evidence_event_id":a.id},{"text":"omitted work","evidence_event_id":b.id}]});
        let content = serde_json::json!({"schema_version":1,"workstreams":[{"id":"synthetic-workstream","title":"Synthetic work","evidence_event_ids":[a.id,b.id],"outcome":[fact]}]});
        let revision = store
            .create_proposal_revision(&workspace, date, Some(&snapshot.id), "generated", &content)
            .unwrap();
        let original = store
            .daily_review_projection_hash(&workspace, date)
            .unwrap();
        store
            .decide_snapshot_evidence(&snapshot.id, &b.id, "omit", None, "synthetic", None)
            .unwrap();
        let changed = store
            .daily_review_projection_hash(&workspace, date)
            .unwrap();
        assert_ne!(original, changed);
        assert!(
            store
                .mark_daily_revision_reviewed(
                    &workspace,
                    date,
                    &revision.id,
                    &revision.content_hash,
                    &original,
                    "wrong"
                )
                .is_err()
        );
        let frozen: Value = serde_json::from_str(
            &review_content_on(
                &store.connect().unwrap(),
                &content.to_string(),
                Some(&snapshot.id),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            frozen["workstreams"][0]["outcome"][0]["text"],
            "Included work"
        );
        assert_eq!(
            frozen["workstreams"][0]["evidence_event_ids"],
            serde_json::json!([a.id])
        );
        store
            .mark_daily_revision_reviewed(
                &workspace,
                date,
                &revision.id,
                &revision.content_hash,
                &changed,
                "Included work",
            )
            .unwrap();
        let reviewed_b = store
            .reviewed_daily_revision(&workspace, date)
            .unwrap()
            .unwrap();
        store.reopen_snapshot_evidence(&snapshot.id, &b.id).unwrap();
        assert!(
            store
                .validate_daily_review_replay(&workspace, date, &revision.id, &original)
                .is_err(),
            "replaying A after B cannot confer approval"
        );

        assert_eq!(
            store
                .daily_review_projection_hash(&workspace, date)
                .unwrap(),
            original
        );
        store
            .mark_daily_revision_reviewed(
                &workspace,
                date,
                &revision.id,
                &revision.content_hash,
                &original,
                "Included work; omitted work",
            )
            .unwrap();
        assert_eq!(
            store
                .reviewed_daily_revision(&workspace, date)
                .unwrap()
                .unwrap()["projection_hash"],
            original
        );
        store
            .decide_snapshot_evidence(&snapshot.id, &b.id, "omit", None, "synthetic", None)
            .unwrap();
        store
            .mark_daily_revision_reviewed(
                &workspace,
                date,
                &revision.id,
                &revision.content_hash,
                &changed,
                "Included work",
            )
            .unwrap();
        let current_b = store
            .reviewed_daily_revision(&workspace, date)
            .unwrap()
            .unwrap();
        assert_eq!(
            current_b["preview_markdown"],
            reviewed_b["preview_markdown"]
        );
        store
            .mark_daily_revision_reviewed(
                &workspace,
                date,
                &revision.id,
                &revision.content_hash,
                &changed,
                "Included work",
            )
            .unwrap();
        assert_eq!(
            current_b,
            store
                .reviewed_daily_revision(&workspace, date)
                .unwrap()
                .unwrap(),
            "identical review preserves approval time"
        );
        let report = store
            .time_report(
                &workspace,
                "UTC",
                date,
                date,
                crate::time_report::PeriodFilters::default(),
            )
            .unwrap();
        let row = &report.days[0].rows[0];
        assert_eq!(row.description, "Included work");
        let row_key = row.key.clone();
        let attribution = row.event_ids.clone();
        store
            .save_time_report_override(
                &workspace,
                date,
                &row_key,
                Some(90),
                Some("Synthetic owner override"),
            )
            .unwrap();
        store
            .create_proposal_revision(
                &workspace,
                date,
                Some(&snapshot.id),
                "advanced_markdown",
                &serde_json::json!("Unreviewed replacement"),
            )
            .unwrap();
        let after = store
            .time_report(
                &workspace,
                "UTC",
                date,
                date,
                crate::time_report::PeriodFilters::default(),
            )
            .unwrap();
        let row = &after.days[0].rows[0];
        assert_eq!(
            row.description, "Included work",
            "saved approval remains preferred through edits"
        );
        assert_eq!(
            after.days[0].reviewed_revision_number,
            Some(revision.revision_number)
        );
        assert_eq!(
            after.days[0].current_revision_number,
            Some(revision.revision_number + 1)
        );
        assert_eq!(row.event_ids, attribution);
        assert_eq!(row.override_minutes, Some(90));
        assert_eq!(
            row.override_description.as_deref(),
            Some("Synthetic owner override")
        );
        store.connect().unwrap().execute_batch("DROP TABLE daily_apply_review_material; DROP TABLE daily_revision_reviews; DELETE FROM schema_migrations WHERE version=40;").unwrap();
        let handles = (0..3)
            .map(|_| {
                let path = store.database_path().to_path_buf();
                std::thread::spawn(move || Store::open(path).unwrap().schema_version().unwrap())
            })
            .collect::<Vec<_>>();
        for handle in handles {
            assert_eq!(handle.join().unwrap(), 40);
        }
        assert!(store.proposal_revision(&revision.id).unwrap().is_some());
    }

    #[test]
    fn verified_conflict_supersession_is_bound_atomic_and_latest_even_at_equal_times() {
        let (store, input) = apply_operation_fixture();
        store.prepare_apply_operation(&input).unwrap();
        let mut next = input.clone();
        next.id = "apply_aaa_fresh".into();
        next.temporary_name = input.temporary_name.replace(&input.id, &next.id);
        next.recovery_payload = Some(b"Synthetic outside edits".to_vec());
        next.expected_original_content_hash = digest(b"Synthetic outside edits");
        let reason = format!("verified_conflict:{}", next.expected_original_content_hash);
        store
            .transition_apply_operation(
                &input.id,
                "prepared",
                "reconciliation_required",
                Some(&reason),
            )
            .unwrap();
        let token = store
            .daily_review_projection_hash(&input.workspace_id, input.local_date)
            .unwrap();
        assert!(
            store
                .prepare_apply_operation_with_review_and_conflict_resolution(
                    &next,
                    Some(("stale", "Synthetic")),
                    true
                )
                .is_err()
        );
        assert_eq!(
            store.apply_operation(&input.id).unwrap().unwrap().state,
            "reconciliation_required",
            "failed fresh approval rolls back supersession"
        );
        assert!(
            store
                .prepare_apply_operation_with_review(&next, Some((&token, "Synthetic")))
                .is_err(),
            "legacy wrapper cannot supersede"
        );
        store
            .prepare_apply_operation_with_review_and_conflict_resolution(
                &next,
                Some((&token, "Synthetic")),
                true,
            )
            .unwrap();
        store.connect().unwrap().execute("UPDATE apply_operations SET updated_at='2026-09-09T12:00:00Z',created_at='2026-09-09T12:00:00Z'",[]).unwrap();
        assert_eq!(
            store
                .latest_apply_operation(&input.workspace_id, input.local_date)
                .unwrap()
                .unwrap()
                .id,
            next.id
        );
        assert_eq!(
            store
                .daily_overview_facts(&input.workspace_id, "UTC", &[input.local_date])
                .unwrap()[0]
                .apply_operation
                .as_ref()
                .unwrap()
                .id,
            next.id
        );
        let old = store.apply_operation(&input.id).unwrap().unwrap();
        assert_eq!(old.state, "failed");
        assert_eq!(old.recovery_payload, input.recovery_payload);
    }

    #[test]
    fn projection_bound_intent_cannot_bypass_unfinished_legacy_operation() {
        let (store, input) = apply_operation_fixture();
        store.prepare_apply_operation(&input).unwrap();
        let mut next = input.clone();
        next.id = "synthetic-projection-intent".into();
        next.temporary_name = input.temporary_name.replace(&input.id, &next.id);
        let token = store
            .daily_review_projection_hash(&input.workspace_id, input.local_date)
            .unwrap();
        assert!(
            store
                .prepare_apply_operation_with_review(&next, Some((&token, "Synthetic summary")))
                .is_err()
        );
        assert!(store.apply_operation(&next.id).unwrap().is_none());
        store
            .transition_apply_operation(
                &input.id,
                "prepared",
                "failed",
                Some("Synthetic verified not applied"),
            )
            .unwrap();
        store
            .prepare_apply_operation_with_review(&next, Some((&token, "Synthetic summary")))
            .unwrap();
        assert!(
            store
                .reviewed_daily_revision(&input.workspace_id, input.local_date)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn apply_review_is_atomic_and_recovery_finalization_is_idempotent() {
        let (store, input) = apply_operation_fixture();
        let projection = store
            .daily_review_projection_hash(&input.workspace_id, input.local_date)
            .unwrap();
        store
            .prepare_apply_operation_with_review(
                &input,
                Some((&projection, "Synthetic approved Markdown")),
            )
            .unwrap();
        assert!(
            store
                .reviewed_daily_revision(&input.workspace_id, input.local_date)
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .finalize_apply_operation(
                    &input.id,
                    &input.revision_id,
                    &input.revision_content_hash
                )
                .is_err()
        );
        store
            .transition_apply_operation(&input.id, "prepared", "writing", None)
            .unwrap();
        store
            .transition_apply_operation(&input.id, "writing", "written", None)
            .unwrap();
        let reopened = Store::open(store.database_path().to_path_buf()).unwrap();
        reopened
            .finalize_apply_operation(&input.id, &input.revision_id, &input.revision_content_hash)
            .unwrap();
        let first = reopened
            .reviewed_daily_revision(&input.workspace_id, input.local_date)
            .unwrap()
            .unwrap();
        assert_eq!(first["preview_markdown"], "Synthetic approved Markdown");
        reopened
            .finalize_apply_operation(&input.id, &input.revision_id, &input.revision_content_hash)
            .unwrap();
        assert_eq!(
            first,
            reopened
                .reviewed_daily_revision(&input.workspace_id, input.local_date)
                .unwrap()
                .unwrap()
        );
    }

    #[test]
    fn exact_review_survives_restart_edits_and_rejects_stale_or_late_confirmation() {
        let (store, workspace, date) = freshness_fixture("review-retention");
        let first = store
            .create_proposal_revision(
                &workspace,
                date,
                None,
                "advanced_markdown",
                &serde_json::json!("Synthetic summary"),
            )
            .unwrap();
        let token = store
            .daily_review_projection_hash(&workspace, date)
            .unwrap();
        store
            .mark_daily_revision_reviewed(
                &workspace,
                date,
                &first.id,
                &first.content_hash,
                &token,
                "Synthetic summary",
            )
            .unwrap();
        store
            .mark_daily_revision_reviewed(
                &workspace,
                date,
                &first.id,
                &first.content_hash,
                &token,
                "Synthetic summary",
            )
            .unwrap();
        let reopened = Store::open(store.database_path().to_path_buf()).unwrap();
        assert_eq!(
            reopened
                .reviewed_daily_revision(&workspace, date)
                .unwrap()
                .unwrap()["revision_id"],
            first.id
        );
        assert!(
            store
                .mark_daily_revision_reviewed(&workspace, date, &first.id, "stale", &token, "wrong")
                .is_err()
        );
        let late = event_at(&store, "codex/test", "Synthetic late update");
        assert_eq!(
            token,
            store
                .daily_review_projection_hash(&workspace, date)
                .unwrap(),
            "late evidence preserves reviewed projection"
        );
        assert!(
            store
                .mark_daily_revision_reviewed(
                    &workspace,
                    date,
                    &first.id,
                    &first.content_hash,
                    &token,
                    "wrong"
                )
                .is_err()
        );
        store
            .defer_daily_evidence(&workspace, date, &first.id, &late.id)
            .unwrap();
        store
            .mark_daily_revision_reviewed(
                &workspace,
                date,
                &first.id,
                &first.content_hash,
                &token,
                "Synthetic summary",
            )
            .unwrap();
        store
            .create_manual_daily_entry(&workspace, date, "Synthetic manual note", &[])
            .unwrap();
        assert!(
            store
                .mark_daily_revision_reviewed(
                    &workspace,
                    date,
                    &first.id,
                    &first.content_hash,
                    &token,
                    "wrong"
                )
                .is_err()
        );
        let second = store
            .create_proposal_revision(
                &workspace,
                date,
                None,
                "advanced_markdown",
                &serde_json::json!("New draft"),
            )
            .unwrap();
        assert_ne!(first.id, second.id);
        let settings = store
            .save_daily_automation_settings(&workspace, false, "00:15", 7, 30, 30, 1, None)
            .unwrap();
        store
            .run_retention_maintenance(&settings, Utc::now() + Duration::days(60))
            .unwrap();
        assert!(store.proposal_revision(&first.id).unwrap().is_some());
        assert_eq!(
            store
                .reviewed_daily_revision(&workspace, date)
                .unwrap()
                .unwrap()["revision_id"],
            first.id
        );
        assert!(
            store
                .mark_daily_revision_reviewed(
                    &workspace,
                    date,
                    &first.id,
                    &first.content_hash,
                    &token,
                    "wrong"
                )
                .is_err()
        );
    }

    #[test]
    fn batch_skip_is_all_or_nothing_and_survives_a_rebuild() {
        let (store, workspace, date) = freshness_fixture("batch-skip");
        let first = store
            .create_proposal_revision(
                &workspace,
                date,
                None,
                "advanced_markdown",
                &serde_json::json!("Reviewed Daily"),
            )
            .expect("revision stores");
        let a = event_at(&store, "codex/test", "update a");
        let b = event_at(&store, "codex/test", "update b");
        let note = event_at(&store, MANUAL_SOURCE, "my note");
        let new_count = |store: &Store| {
            store
                .daily_overview_facts(&workspace, "UTC", &[date])
                .unwrap()[0]
                .new_evidence_count
        };
        assert_eq!(new_count(&store), 2);

        // A note in the batch rejects the whole batch.
        assert!(
            store
                .defer_daily_evidence_batch(
                    &workspace,
                    date,
                    &first.id,
                    &[a.id.clone(), note.id.clone()],
                )
                .is_err()
        );
        assert_eq!(new_count(&store), 2, "nothing was skipped");
        // A stale revision is refused.
        assert!(
            store
                .defer_daily_evidence_batch(&workspace, date, "stale", std::slice::from_ref(&a.id))
                .is_err()
        );

        assert_eq!(
            store
                .defer_daily_evidence_batch(
                    &workspace,
                    date,
                    &first.id,
                    &[a.id.clone(), b.id.clone()],
                )
                .unwrap(),
            2
        );
        assert_eq!(new_count(&store), 0);

        // Undo brings both back, then skip b only.
        store
            .reopen_deferred_daily_evidence_batch(
                &workspace,
                date,
                &first.id,
                &[a.id.clone(), b.id.clone()],
            )
            .unwrap();
        assert_eq!(new_count(&store), 2);
        store
            .defer_daily_evidence_batch(&workspace, date, &first.id, std::slice::from_ref(&b.id))
            .unwrap();

        // A rebuilt draft that includes a keeps b skipped.
        let snapshot = store
            .create_evidence_snapshot(&workspace, date, std::slice::from_ref(&a.id))
            .expect("snapshot stores");
        let second = store
            .create_proposal_revision(
                &workspace,
                date,
                Some(&snapshot.id),
                "advanced_markdown",
                &serde_json::json!("Updated Daily"),
            )
            .expect("replacement revision stores");
        let carried = store
            .active_daily_evidence_deferrals(&workspace, date, &second.id)
            .unwrap();
        assert_eq!(carried.len(), 1);
        assert_eq!(carried[0].event_id, b.id);
        assert_eq!(new_count(&store), 0, "skipped update does not reappear");
    }

    #[test]
    fn daily_overview_counts_all_events_without_loading_their_payloads() {
        let store = Store::open(std::env::temp_dir().join(format!(
            "log-inbox-daily-overview-{}.sqlite3",
            Uuid::new_v4()
        )))
        .expect("store opens");
        let profile = store
            .create_pending_workspace_profile(
                "overview-binding",
                "UTC",
                "Work Log",
                "{date}.md",
                None,
                "markdown",
            )
            .and_then(|profile| store.activate_workspace_profile(&profile.id))
            .expect("profile activates");
        let date = NaiveDate::from_ymd_opt(2026, 9, 9).unwrap();
        for sequence in 0..501 {
            store
                .insert_event(LogEventInput {
                    source: "codex/test".to_owned(),
                    level: Some("info".to_owned()),
                    timestamp: Some("2026-09-09T12:00:00Z".parse().unwrap()),
                    message: format!("event {sequence}"),
                    metadata: None,
                    fingerprint: None,
                })
                .expect("event stores");
        }

        let overview = store
            .daily_overview_facts(&profile.id, "UTC", &[date])
            .expect("overview reads");
        assert_eq!(overview.len(), 1);
        assert_eq!(overview[0].event_count, 501);
        assert_eq!(overview[0].new_evidence_count, 0);
    }

    #[test]
    fn dismissal_and_reopen_are_bound_to_the_exact_current_revision() {
        let store = Store::open(std::env::temp_dir().join(format!(
            "log-inbox-daily-dismissal-{}.sqlite3",
            Uuid::new_v4()
        )))
        .expect("store opens");
        let profile = store
            .create_pending_workspace_profile(
                "dismissal-binding",
                "UTC",
                "Work Log",
                "{date}.md",
                None,
                "markdown",
            )
            .and_then(|profile| store.activate_workspace_profile(&profile.id))
            .expect("profile activates");
        let date = NaiveDate::from_ymd_opt(2026, 9, 9).unwrap();
        store
            .ensure_daily_day(date, "Work Log/2026-09-09.md", None)
            .expect("day freezes");
        let manual = store
            .create_manual_daily_entry(&profile.id, date, "Dismissible note", &[])
            .expect("manual note stores");
        let revision = store
            .create_proposal_revision(
                &profile.id,
                date,
                None,
                "manual",
                &serde_json::json!({
                    "schema_version": 1,
                    "manual_entry_ids": [manual.id],
                    "workstreams": []
                }),
            )
            .expect("revision stores");
        let dismissal = store
            .dismiss_daily_revision(&profile.id, date, &revision.id)
            .expect("revision dismisses");
        assert_eq!(dismissal.revision_content_hash, revision.content_hash);
        assert_eq!(
            store
                .daily_day(&profile.id, date)
                .unwrap()
                .unwrap()
                .review_status,
            "dismissed"
        );
        assert!(
            store
                .reopen_daily_revision(&profile.id, date, "revision_stale")
                .unwrap_err()
                .to_string()
                .contains("revision changed")
        );
        let reopened = store
            .reopen_daily_revision(&profile.id, date, &revision.id)
            .expect("revision reopens");
        assert!(reopened.reopened_at.is_some());
        assert_eq!(
            store
                .daily_day(&profile.id, date)
                .unwrap()
                .unwrap()
                .review_status,
            "in_review"
        );
    }

    #[test]
    fn retention_maintenance_preserves_manual_content_and_active_resolutions() {
        let store = Store::open(std::env::temp_dir().join(format!(
            "log-inbox-daily-retention-maintenance-{}.sqlite3",
            Uuid::new_v4()
        )))
        .expect("store opens");
        let profile = store
            .create_pending_workspace_profile(
                "maintenance-binding",
                "UTC",
                "Work Log",
                "{date}.md",
                None,
                "markdown",
            )
            .and_then(|profile| store.activate_workspace_profile(&profile.id))
            .expect("profile activates");
        let settings = store
            .save_daily_automation_settings(&profile.id, false, "00:15", 7, 30, 30, 30, None)
            .expect("retention policy saves");
        let date = NaiveDate::from_ymd_opt(2026, 7, 1).unwrap();
        store
            .ensure_daily_day(date, "Work Log/2026-07-01.md", None)
            .expect("day freezes");
        let manual = store
            .create_manual_daily_entry(&profile.id, date, "Keep this manual note", &[])
            .expect("manual note stores");
        let revision = store
            .create_proposal_revision(
                &profile.id,
                date,
                None,
                "manual",
                &serde_json::json!({
                    "schema_version": 1,
                    "manual_entry_ids": [manual.id],
                    "workstreams": []
                }),
            )
            .expect("manual revision stores");
        store
            .dismiss_daily_revision(&profile.id, date, &revision.id)
            .expect("active dismissal stores");
        let raw = store
            .insert_event(LogEventInput {
                source: "codex/test".to_owned(),
                level: None,
                timestamp: Some("2026-07-01T12:00:00Z".parse().unwrap()),
                message: "expiring raw evidence".to_owned(),
                metadata: None,
                fingerprint: None,
            })
            .expect("raw event stores");
        let now: DateTime<Utc> = "2026-09-10T12:00:00Z".parse().unwrap();
        store
            .connect()
            .unwrap()
            .execute(
                "UPDATE log_events SET received_at = ?1 WHERE id = ?2",
                params![(now - Duration::days(31)).to_rfc3339(), raw.id],
            )
            .expect("raw event ages");

        let report = store
            .run_retention_maintenance(&settings, now)
            .expect("maintenance runs");
        assert_eq!(report.raw_events_deleted, 1);
        assert_eq!(
            store.manual_daily_entries(&profile.id, date).unwrap(),
            vec![manual]
        );
        assert!(store.proposal_revision(&revision.id).unwrap().is_some());
        assert!(
            store
                .daily_dismissal(&revision.id)
                .unwrap()
                .unwrap()
                .reopened_at
                .is_none()
        );
    }

    fn apply_operation_fixture() -> (Store, PrepareApplyOperation) {
        let store = Store::open(std::env::temp_dir().join(format!(
            "log-inbox-apply-operation-{}.sqlite3",
            Uuid::new_v4()
        )))
        .expect("store opens");
        let profile = store
            .create_pending_workspace_profile(
                "apply-binding",
                "UTC",
                "Work Log",
                "{date}.md",
                None,
                "markdown",
            )
            .expect("profile stores");
        let profile = store
            .activate_workspace_profile(&profile.id)
            .expect("profile activates");
        let date = NaiveDate::from_ymd_opt(2026, 9, 9).unwrap();
        let day = store
            .ensure_daily_day(date, "Work Log/2026-09-09.md", None)
            .expect("day freezes");
        let revision = store
            .create_proposal_revision(
                &profile.id,
                date,
                None,
                "advanced_markdown",
                &serde_json::json!("Reviewed daily content"),
            )
            .expect("revision stores");
        let input = PrepareApplyOperation {
            id: "apply_2026-09-09_primary".to_owned(),
            workspace_id: profile.id,
            local_date: date,
            revision_id: revision.id,
            revision_content_hash: revision.content_hash,
            destination_path: day.destination_path,
            expected_old_block_hash: Some("a".repeat(64)),
            intended_new_block_hash: "b".repeat(64),
            expected_target_exists: true,
            expected_original_content_hash: digest(b"original daily note"),
            intended_updated_content_hash: "c".repeat(64),
            temporary_name: ".2026-09-09.md.log-inbox-apply_2026-09-09_primary.tmp".to_owned(),
            recovery_payload: Some(b"original daily note".to_vec()),
            recovery_path: None,
        };
        (store, input)
    }

    #[test]
    fn prepares_apply_operations_idempotently_with_immutable_exact_inputs() {
        let (store, input) = apply_operation_fixture();
        let prepared = store
            .prepare_apply_operation(&input)
            .expect("operation prepares");
        assert_eq!(prepared.state, "prepared");
        assert_eq!(prepared.revision_content_hash, input.revision_content_hash);
        assert_eq!(
            prepared.expected_old_block_hash,
            input.expected_old_block_hash
        );
        assert_eq!(prepared.recovery_payload, input.recovery_payload);
        assert_eq!(prepared.expected_target_exists, Some(true));
        assert_eq!(
            prepared.expected_original_content_hash.as_deref(),
            Some(input.expected_original_content_hash.as_str())
        );
        assert_eq!(
            prepared.intended_updated_content_hash.as_deref(),
            Some(input.intended_updated_content_hash.as_str())
        );
        assert_eq!(
            prepared.temporary_name.as_deref(),
            Some(input.temporary_name.as_str())
        );
        assert_eq!(
            store
                .prepare_apply_operation(&input)
                .expect("identical retry resolves"),
            prepared
        );
        assert_eq!(
            store
                .apply_operation(&input.id)
                .expect("operation reads")
                .expect("operation exists"),
            prepared
        );

        let mut conflicting = input.clone();
        conflicting.intended_new_block_hash = "c".repeat(64);
        assert!(
            store
                .prepare_apply_operation(&conflicting)
                .unwrap_err()
                .to_string()
                .contains("different immutable inputs")
        );
        let mut changed_original = input.clone();
        changed_original.recovery_payload = Some(b"different original".to_vec());
        changed_original.expected_original_content_hash = digest(b"different original");
        assert!(
            store
                .prepare_apply_operation(&changed_original)
                .unwrap_err()
                .to_string()
                .contains("different immutable inputs")
        );
        let mut wrong_revision_hash = input.clone();
        wrong_revision_hash.id = "apply_wrong_revision_hash".to_owned();
        wrong_revision_hash.temporary_name =
            ".2026-09-09.md.log-inbox-apply_wrong_revision_hash.tmp".to_owned();
        wrong_revision_hash.revision_content_hash = "c".repeat(64);
        assert!(
            store
                .prepare_apply_operation(&wrong_revision_hash)
                .unwrap_err()
                .to_string()
                .contains("content hash does not match")
        );
        let mut wrong_destination = input.clone();
        wrong_destination.id = "apply_wrong_destination".to_owned();
        wrong_destination.destination_path = "Work Log/other.md".to_owned();
        wrong_destination.temporary_name =
            ".other.md.log-inbox-apply_wrong_destination.tmp".to_owned();
        assert!(
            store
                .prepare_apply_operation(&wrong_destination)
                .unwrap_err()
                .to_string()
                .contains("frozen daily destination")
        );
        assert!(
            store
                .connect()
                .unwrap()
                .execute(
                    "UPDATE apply_operations SET destination_path = 'other.md' WHERE id = ?1",
                    params![input.id],
                )
                .is_err()
        );
        assert!(
            store
                .connect()
                .unwrap()
                .execute(
                    r#"INSERT INTO apply_operations
                        (id, workspace_id, local_date, revision_id, revision_content_hash,
                         destination_path, expected_old_block_hash, intended_new_block_hash,
                         recovery_payload, recovery_path, state, failure_reason, created_at, updated_at)
                       SELECT 'apply_missing_identity', workspace_id, local_date, revision_id,
                         revision_content_hash, destination_path, expected_old_block_hash,
                         intended_new_block_hash, recovery_payload, recovery_path, state,
                         failure_reason, created_at, updated_at
                       FROM apply_operations WHERE id = ?1"#,
                    params![input.id],
                )
                .is_err()
        );
    }

    #[test]
    fn guards_apply_operation_transitions_and_makes_retries_idempotent() {
        let (store, input) = apply_operation_fixture();
        store
            .prepare_apply_operation(&input)
            .expect("operation prepares");
        assert!(
            store
                .transition_apply_operation(&input.id, "prepared", "written", None)
                .unwrap_err()
                .to_string()
                .contains("not allowed")
        );
        let writing = store
            .transition_apply_operation(&input.id, "prepared", "writing", None)
            .expect("writing records");
        assert_eq!(writing.state, "writing");
        assert_eq!(
            store
                .transition_apply_operation(&input.id, "prepared", "writing", None)
                .expect("transition retry resolves"),
            writing
        );
        assert!(
            store
                .transition_apply_operation(&input.id, "prepared", "failed", Some("write failed"))
                .unwrap_err()
                .to_string()
                .contains("state changed")
        );
        let written = store
            .transition_apply_operation(&input.id, "writing", "written", None)
            .expect("written records");
        assert_eq!(written.state, "written");
        let finalized = store
            .finalize_apply_operation(&input.id, &input.revision_id, &input.revision_content_hash)
            .expect("finalized records");
        assert_eq!(finalized.state, "finalized");
        assert!(
            store
                .transition_apply_operation(&input.id, "finalized", "writing", None)
                .unwrap_err()
                .to_string()
                .contains("not allowed")
        );

        let mut recovery = input.clone();
        recovery.id = "apply_recovery_path".to_owned();
        recovery.temporary_name = ".2026-09-09.md.log-inbox-apply_recovery_path.tmp".to_owned();
        recovery.recovery_payload = None;
        recovery.recovery_path = Some("recovery/apply_recovery_path.md".to_owned());
        store
            .prepare_apply_operation(&recovery)
            .expect("path-backed recovery prepares");
        let failed = store
            .transition_apply_operation(
                &recovery.id,
                "prepared",
                "failed",
                Some("preflight failed"),
            )
            .expect("failure records");
        assert_eq!(failed.failure_reason.as_deref(), Some("preflight failed"));
        let retried = store
            .transition_apply_operation(&recovery.id, "failed", "prepared", None)
            .expect("failed operation can retry with the same identity");
        assert_eq!(retried.state, "prepared");
        assert_eq!(retried.failure_reason, None);
        let reconciliation = store
            .transition_apply_operation(
                &recovery.id,
                "prepared",
                "reconciliation_required",
                Some("destination changed after review"),
            )
            .expect("reconciliation records");
        assert_eq!(reconciliation.state, "reconciliation_required");
        let unfinished = store
            .list_unfinished_apply_operations(10)
            .expect("unfinished operations list");
        assert_eq!(unfinished.len(), 1);
        assert_eq!(unfinished[0].id, recovery.id);
    }

    #[test]
    fn retention_expires_only_finalized_recovery_and_unreferenced_revision_history() {
        let (store, input) = apply_operation_fixture();
        let profile = store.active_workspace_profile().unwrap().unwrap();
        let settings = store
            .save_daily_automation_settings(&profile.id, false, "00:15", 7, 30, 30, 1, None)
            .expect("retention policy saves");
        store
            .prepare_apply_operation(&input)
            .expect("operation prepares");
        assert!(
            store
                .connect()
                .unwrap()
                .execute(
                    "UPDATE apply_operations SET recovery_payload = X'' WHERE id = ?1",
                    params![input.id],
                )
                .is_err(),
            "unfinished recovery material stays immutable"
        );
        store
            .transition_apply_operation(&input.id, "prepared", "writing", None)
            .unwrap();
        store
            .transition_apply_operation(&input.id, "writing", "written", None)
            .unwrap();
        store
            .finalize_apply_operation(&input.id, &input.revision_id, &input.revision_content_hash)
            .expect("operation finalizes");

        let history_date = NaiveDate::from_ymd_opt(2026, 9, 10).unwrap();
        store
            .ensure_daily_day(history_date, "Work Log/2026-09-10.md", None)
            .unwrap();
        let stale_revision = store
            .create_proposal_revision(
                &profile.id,
                history_date,
                None,
                "advanced_markdown",
                &serde_json::json!("superseded content"),
            )
            .unwrap();
        let current_revision = store
            .create_proposal_revision(
                &profile.id,
                history_date,
                None,
                "advanced_markdown",
                &serde_json::json!("current content"),
            )
            .unwrap();
        let orphan_event = store
            .insert_event(LogEventInput {
                source: "codex/test".to_owned(),
                level: None,
                timestamp: Some("2026-09-10T12:00:00Z".parse().unwrap()),
                message: "orphaned generation evidence".to_owned(),
                metadata: None,
                fingerprint: None,
            })
            .unwrap();
        let orphan_snapshot = store
            .create_evidence_snapshot(
                &profile.id,
                history_date,
                std::slice::from_ref(&orphan_event.id),
            )
            .unwrap();
        let orphan_context_snapshot = store
            .create_context_snapshot(
                &profile.id,
                history_date,
                &serde_json::json!({"schema_version": 1, "workstream_links": {}}),
            )
            .unwrap();

        let report = store
            .run_retention_maintenance(&settings, Utc::now() + Duration::days(31))
            .expect("maintenance runs");
        assert_eq!(report.finalized_recovery_scrubbed, 1);
        assert_eq!(report.stale_revisions_deleted, 1);
        assert_eq!(report.orphan_snapshots_deleted, 1);
        assert_eq!(report.orphan_context_snapshots_deleted, 1);
        let scrubbed = store.apply_operation(&input.id).unwrap().unwrap();
        assert_eq!(scrubbed.recovery_payload, Some(Vec::new()));
        assert_eq!(scrubbed.recovery_path, None);
        assert_eq!(scrubbed.temporary_name.as_deref(), Some(""));
        assert!(
            store
                .proposal_revision(&stale_revision.id)
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .proposal_revision(&current_revision.id)
                .unwrap()
                .is_some()
        );
        assert!(
            store
                .evidence_snapshot(&orphan_snapshot.id)
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .context_snapshot(&orphan_context_snapshot.id)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn finalization_is_atomic_for_the_exact_revision_and_included_evidence() {
        let store = Store::open(std::env::temp_dir().join(format!(
            "log-inbox-apply-finalization-{}.sqlite3",
            Uuid::new_v4()
        )))
        .expect("store opens");
        let profile = store
            .create_pending_workspace_profile(
                "binding",
                "UTC",
                "Work Log",
                "{date}.md",
                None,
                "markdown",
            )
            .and_then(|profile| store.activate_workspace_profile(&profile.id))
            .expect("profile activates");
        let date = NaiveDate::from_ymd_opt(2026, 9, 9).unwrap();
        let day = store
            .ensure_daily_day(date, "Work Log/2026-09-09.md", None)
            .expect("day freezes");
        let mut event_ids = Vec::new();
        for hour in [1, 2] {
            event_ids.push(
                store
                    .insert_event(LogEventInput {
                        source: "codex/test".to_owned(),
                        level: None,
                        timestamp: Some(day.start_utc + chrono::Duration::hours(hour)),
                        message: format!("evidence {hour}"),
                        metadata: None,
                        fingerprint: None,
                    })
                    .expect("event stores")
                    .id,
            );
        }
        let snapshot = store
            .create_evidence_snapshot(&profile.id, date, &event_ids)
            .expect("snapshot stores");
        // Untouched evidence is included by default; only exclusions need decisions.
        store
            .decide_snapshot_evidence(
                &snapshot.id,
                &event_ids[1],
                "omit",
                None,
                "owner",
                Some("noise"),
            )
            .expect("omit records");
        let revision = store
            .create_proposal_revision(
                &profile.id,
                date,
                Some(&snapshot.id),
                "generated",
                &serde_json::json!({
                    "schema_version": 1,
                    "workstreams": [{
                        "id": "work",
                        "title": "Work",
                        "evidence_event_ids": event_ids,
                        "outcome": [{ "text": "Completed work.", "evidence_event_ids": event_ids }]
                    }]
                }),
            )
            .expect("revision stores");
        let input = PrepareApplyOperation {
            id: "apply_evidence".to_owned(),
            workspace_id: profile.id.clone(),
            local_date: date,
            revision_id: revision.id,
            revision_content_hash: revision.content_hash,
            destination_path: day.destination_path,
            expected_old_block_hash: None,
            intended_new_block_hash: "b".repeat(64),
            expected_target_exists: false,
            expected_original_content_hash: digest(b""),
            intended_updated_content_hash: "c".repeat(64),
            temporary_name: ".2026-09-09.md.log-inbox-apply_evidence.tmp".to_owned(),
            recovery_payload: Some(Vec::new()),
            recovery_path: None,
        };
        store
            .prepare_apply_operation(&input)
            .expect("apply prepares");
        store
            .transition_apply_operation(&input.id, "prepared", "writing", None)
            .and_then(|_| store.transition_apply_operation(&input.id, "writing", "written", None))
            .expect("write records");
        let finalized = store
            .finalize_apply_operation(&input.id, &input.revision_id, &input.revision_content_hash)
            .expect("finalization succeeds");
        assert_eq!(finalized.state, "finalized");
        assert_eq!(
            store
                .daily_day(&profile.id, date)
                .unwrap()
                .unwrap()
                .review_status,
            "applied"
        );
        let events = store.get_events_by_ids(&event_ids).expect("events read");
        assert!(events[0].reviewed);
        assert!(!events[1].reviewed);
        assert_eq!(
            store.snapshot_evidence(&snapshot.id).unwrap()[1]
                .disposition
                .as_deref(),
            Some("omit")
        );
        assert_eq!(
            store
                .finalize_apply_operation(
                    &input.id,
                    &input.revision_id,
                    &input.revision_content_hash
                )
                .expect("finalization retry resolves"),
            finalized
        );
    }

    #[test]
    fn stale_revisions_cannot_finalize_and_unfinished_operations_are_recoverable() {
        let (store, input) = apply_operation_fixture();
        store
            .prepare_apply_operation(&input)
            .expect("apply prepares");
        store
            .transition_apply_operation(&input.id, "prepared", "writing", None)
            .and_then(|_| store.transition_apply_operation(&input.id, "writing", "written", None))
            .expect("write records");
        store
            .create_proposal_revision(
                &input.workspace_id,
                input.local_date,
                None,
                "advanced_markdown",
                &serde_json::json!("Newer reviewed content"),
            )
            .expect("newer revision stores");
        assert!(
            store
                .finalize_apply_operation(
                    &input.id,
                    &input.revision_id,
                    &input.revision_content_hash
                )
                .unwrap_err()
                .to_string()
                .contains("revision changed")
        );
        assert_eq!(
            store.apply_operation(&input.id).unwrap().unwrap().state,
            "written"
        );
        assert_ne!(
            store
                .daily_day(&input.workspace_id, input.local_date)
                .unwrap()
                .unwrap()
                .review_status,
            "applied"
        );
        let unfinished = store.list_unfinished_apply_operations(10).unwrap();
        assert_eq!(unfinished.len(), 1);
        assert_eq!(unfinished[0].id, input.id);
        assert!(store.list_unfinished_apply_operations(0).unwrap().len() <= 1);
    }
}
