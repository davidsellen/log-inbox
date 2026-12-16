//! Time report rows: one row per day, project and reported work item, with a
//! description and an *estimate* of observed activity time.
//!
//! Events carry no durations. Observed time is the union of the gaps between
//! consecutive events of one session, counting only gaps up to
//! [`IDLE_GAP_MINUTES`]. Overlapping sessions on the same row count once. Rows
//! whose events are all session start/stop signals get no proposed time. Owner
//! overrides are stored separately and never change the evidence.

use crate::{daily::resolve_day, models::StoredLogEvent, space, store::Store};
use anyhow::{Result, ensure};
use chrono::{DateTime, Datelike, NaiveDate, Utc, Weekday};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub const IDLE_GAP_MINUTES: i64 = 30;
pub const MAX_PERIOD_DAYS: i64 = 31;
const MAX_EVENTS_PER_DAY: usize = 500;
const UNASSIGNED: &str = "Unassigned";

pub type Span = (DateTime<Utc>, DateTime<Utc>);

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PeriodFilters {
    #[serde(default)]
    pub weekdays_only: bool,
    #[serde(default)]
    pub exclude_projects: Vec<String>,
    #[serde(default)]
    pub exclude_sources: Vec<String>,
}

impl PeriodFilters {
    fn excludes(&self, event: &StoredLogEvent) -> bool {
        let project = event_project(event).to_lowercase();
        let repo = text_field(event, "repo").map(str::to_lowercase);
        self.exclude_projects.iter().any(|excluded| {
            let excluded = excluded.trim().to_lowercase();
            !excluded.is_empty() && (project == excluded || repo.as_deref() == Some(&excluded))
        }) || self.exclude_sources.iter().any(|excluded| {
            let excluded = excluded.trim();
            !excluded.is_empty()
                && (event.source == excluded || event.source.starts_with(&format!("{excluded}/")))
        })
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TimeReportRow {
    pub key: String,
    pub date: NaiveDate,
    pub project: String,
    pub work_item: Option<String>,
    pub description: String,
    /// `daily_note` when taken from the day's current reviewed draft, otherwise `activity`.
    pub description_source: &'static str,
    pub observed_minutes: Option<i64>,
    pub first_seen: DateTime<Utc>,
    pub last_seen: DateTime<Utc>,
    pub event_ids: Vec<String>,
    pub flags: Vec<&'static str>,
    pub override_minutes: Option<i64>,
    pub override_description: Option<String>,
    /// Added by the owner by hand (`owner/manual`): fixed minutes, not observed.
    pub manual: bool,
    /// Where this row sits in Space: product first, then each page below it.
    /// Empty means not placed yet ("Other"). It still counts in the hours.
    pub space_path: Vec<String>,
}

impl TimeReportRow {
    /// The minutes that count: the owner's number, else the estimate or manual time.
    pub fn minutes(&self) -> Option<i64> {
        self.override_minutes.or(self.observed_minutes)
    }
}

/// The Space page names for one event's details, product first. Groups are
/// folders from imported notes and are left out. Empty when nothing matches.
pub fn space_path(meta: &Value, snapshot: &space::Snapshot) -> Vec<String> {
    let resolved = space::resolve(meta, snapshot);
    let mut current = resolved.feature_id.or(resolved.product_id);
    let mut names = Vec::new();
    for _ in 0..64 {
        let Some(node) = current.and_then(|id| snapshot.nodes.iter().find(|n| n.id == id)) else {
            break;
        };
        if node.kind != "group" {
            names.push(node.name.clone());
        }
        current = node.parent_id;
    }
    names.reverse();
    names
}

/// Give every row of a day its Space path, using the first of its events that
/// resolves. A manual entry that names a page Space no longer has keeps the
/// path it was typed with.
pub fn assign_space_paths(
    day: &mut TimeReportDay,
    events: &[StoredLogEvent],
    snapshot: &space::Snapshot,
) {
    for row in &mut day.rows {
        row.space_path = row
            .event_ids
            .iter()
            .filter_map(|id| events.iter().find(|event| &event.id == id))
            .find_map(|event| {
                let path = space_path(&Value::Object(event.metadata.clone()), snapshot);
                if !path.is_empty() {
                    return Some(path);
                }
                let typed = event
                    .metadata
                    .get("space_path")
                    .and_then(Value::as_array)?
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect::<Vec<_>>();
                (is_manual(event) && !typed.is_empty()).then_some(typed)
            })
            .unwrap_or_default();
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TimeReportDay {
    pub reviewed_revision_number: Option<u64>,
    pub current_revision_number: Option<u64>,
    pub date: NaiveDate,
    pub rows: Vec<TimeReportRow>,
    /// Union of all observed spans for the day; parallel projects count once here.
    pub observed_minutes: i64,
    pub excluded_events: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TimeReport {
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub timezone: String,
    pub filters: PeriodFilters,
    pub idle_gap_minutes: i64,
    pub days: Vec<TimeReportDay>,
}

fn text_field<'a>(event: &'a StoredLogEvent, field: &str) -> Option<&'a str> {
    event
        .metadata
        .get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// The billing project: repository, then working folder, then reported product.
/// Without any of those, the source prefix before the first '/' (for example
/// "codex" or "claude-code") is used, and "Unassigned" if there is none.
pub fn event_project(event: &StoredLogEvent) -> String {
    ["repo", "project", "product"]
        .into_iter()
        .find_map(|field| text_field(event, field))
        .or_else(|| {
            if is_manual(event) {
                return None;
            }
            event
                .source
                .split('/')
                .next()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or(UNASSIGNED)
        .to_owned()
}

/// An entry the owner added by hand with quick add.
pub fn is_manual(event: &StoredLogEvent) -> bool {
    event.source == crate::manual_entry::MANUAL_SOURCE
}

fn is_deleted_manual(event: &StoredLogEvent) -> bool {
    is_manual(event)
        && event
            .metadata
            .get("manual_entry_deleted")
            .and_then(Value::as_bool)
            == Some(true)
}

/// A note typed in Daily without a duration: it counts no time.
fn is_untimed_manual(event: &StoredLogEvent) -> bool {
    is_manual(event) && !event.metadata.contains_key("manual_minutes")
}

fn manual_minutes(event: &StoredLogEvent) -> i64 {
    event
        .metadata
        .get("manual_minutes")
        .and_then(Value::as_i64)
        .unwrap_or(0)
        .clamp(0, crate::manual_entry::MAX_MINUTES)
}

pub(crate) fn manual_row(date: NaiveDate, event: &StoredLogEvent) -> TimeReportRow {
    let project = event_project(event);
    let path = event
        .metadata
        .get("space_path")
        .and_then(Value::as_array)
        .map(|names| {
            names
                .iter()
                .filter_map(Value::as_str)
                .skip(1)
                .collect::<Vec<_>>()
                .join(" › ")
        })
        .filter(|label| !label.is_empty());
    TimeReportRow {
        key: format!(
            "{project}\u{1f}{}\u{1f}manual:{}",
            path.as_deref().unwrap_or(""),
            event.id
        ),
        date,
        project,
        work_item: path,
        description: event.message.clone(),
        description_source: "manual",
        observed_minutes: Some(manual_minutes(event)),
        first_seen: event.timestamp,
        last_seen: event.timestamp,
        event_ids: vec![event.id.clone()],
        flags: vec!["manual"],
        override_minutes: None,
        override_description: None,
        manual: true,
        space_path: Vec::new(),
    }
}

fn event_work_item(event: &StoredLogEvent) -> Option<String> {
    match event.metadata.get("work_item")? {
        Value::String(value) if !value.trim().is_empty() => Some(value.trim().to_owned()),
        Value::Number(value) => Some(value.to_string()),
        Value::Object(map) => {
            ["id", "key", "number"]
                .into_iter()
                .find_map(|field| match map.get(field)? {
                    Value::String(value) if !value.trim().is_empty() => {
                        Some(value.trim().to_owned())
                    }
                    Value::Number(value) => Some(value.to_string()),
                    _ => None,
                })
        }
        _ => None,
    }
}

/// Session start/stop pings that say nothing about the work itself.
pub fn is_lifecycle_signal(event: &StoredLogEvent) -> bool {
    if matches!(
        text_field(event, "event_type"),
        Some("start" | "session_end")
    ) {
        return true;
    }
    let message = event.message.trim().trim_end_matches('.').to_lowercase();
    message.len() <= 60
        && ["turn completed", "session started", "session ended"]
            .iter()
            .any(|suffix| message.ends_with(suffix))
}

fn row_key(project: &str, work_item: Option<&str>) -> String {
    format!("{project}\u{1f}{}", work_item.unwrap_or(""))
}

pub fn merge_minutes(mut spans: Vec<Span>) -> i64 {
    spans.sort();
    let mut total = chrono::Duration::zero();
    let mut current: Option<Span> = None;
    for (start, end) in spans {
        match current {
            Some((open, close)) if start <= close => current = Some((open, close.max(end))),
            Some((open, close)) => {
                total += close - open;
                current = Some((start, end));
            }
            None => current = Some((start, end)),
        }
    }
    if let Some((open, close)) = current {
        total += close - open;
    }
    (total.num_seconds() + 30) / 60
}

pub fn clip(text: &str, limit: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= limit {
        return text;
    }
    // Cut at a word boundary so a description never ends mid-word.
    let cut = text.chars().take(limit - 1).collect::<String>();
    let cut = cut.rsplit_once(' ').map_or(cut.as_str(), |(head, _)| head);
    format!("{}…", cut.trim_end_matches([',', ';', ':', ' ']))
}

/// The first sentence of a report, readable on its own in a time sheet.
pub fn first_sentence(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let end = text
        .char_indices()
        .find(|(index, character)| {
            matches!(character, '.' | '!' | '?' | ';')
                && text[index + 1..].starts_with(' ')
                && *index >= 20
        })
        .map_or(text.len(), |(index, _)| index);
    let sentence = clip(text[..end].trim_end_matches(['.', ';']), 160);
    let mut characters = sentence.chars();
    characters.next().map_or_else(String::new, |first| {
        let mut out = first.to_uppercase().collect::<String>();
        out.push_str(characters.as_str());
        if !out.ends_with(['.', '!', '?', '…']) {
            out.push('.');
        }
        out
    })
}

/// Outcome text of the reviewed draft's workstreams that cite this row's events.
/// Only workstreams whose same-day evidence belongs to this row alone are used,
/// so a cross-project workstream never puts another project's work in a row.
fn note_description(
    revision: &Value,
    event_ids: &BTreeSet<&str>,
    day_ids: &BTreeSet<&str>,
) -> Option<String> {
    if let Some(topics) = revision
        .get("_reviewed_projection")
        .filter(|v| v.as_bool() == Some(true))
        .and_then(|_| revision.get("recap"))
        .and_then(|r| r.get("topics"))
        .and_then(Value::as_array)
    {
        let parts = topics
            .iter()
            .filter_map(|t| t.get("done"))
            .filter(|f| {
                f.get("evidence_event_ids")
                    .and_then(Value::as_array)
                    .is_some_and(|ids| {
                        !ids.is_empty()
                            && ids
                                .iter()
                                .filter_map(Value::as_str)
                                .all(|id| day_ids.contains(id) && event_ids.contains(id))
                    })
            })
            .filter_map(|f| f.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>();
        if !parts.is_empty() {
            return Some(clip(&parts.join(" "), 600));
        }
    }
    let mut parts = Vec::new();
    for workstream in revision.get("workstreams")?.as_array()? {
        let cited = workstream
            .get("evidence_event_ids")
            .and_then(Value::as_array)
            .map(|ids| {
                ids.iter()
                    .filter_map(Value::as_str)
                    .filter(|id| day_ids.contains(id))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if cited.is_empty() || !cited.iter().all(|id| event_ids.contains(id)) {
            continue;
        }
        let outcomes = workstream
            .get("outcome")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.get("text").and_then(Value::as_str))
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if outcomes.is_empty() {
            if let Some(title) = workstream.get("title").and_then(Value::as_str) {
                parts.push(title.trim().to_owned());
            }
        } else {
            parts.extend(outcomes.into_iter().map(str::to_owned));
        }
    }
    (!parts.is_empty()).then(|| clip(&parts.join(" "), 600))
}

fn activity_description(events: &[&StoredLogEvent]) -> String {
    // Finished updates say what was achieved; earlier ones are context.
    let mut ordered = events
        .iter()
        .filter(|event| !is_lifecycle_signal(event))
        .collect::<Vec<_>>();
    ordered.sort_by_key(|event| {
        let finished = matches!(
            text_field(event, "event_type"),
            Some("complete" | "completed" | "blocked" | "failed")
        );
        (!finished, std::cmp::Reverse(event.timestamp))
    });
    let mut seen = BTreeSet::new();
    let mut parts = Vec::new();
    for event in ordered {
        let sentence = first_sentence(text_field(event, "outcome").unwrap_or(&event.message));
        if !sentence.is_empty() && seen.insert(sentence.to_lowercase()) {
            parts.push(sentence);
        }
        if parts.len() == 2 {
            break;
        }
    }
    if parts.is_empty() {
        "Session activity only; no work summary was reported.".to_owned()
    } else {
        parts.join(" ")
    }
}

/// Build one day's rows. `filtered` means the request excluded some of the day's
/// events, so the stored draft (which may mention excluded work) is not used.
pub fn build_day(
    date: NaiveDate,
    events: &[StoredLogEvent],
    revision: Option<&Value>,
    filters: &PeriodFilters,
    truncated: bool,
) -> TimeReportDay {
    let visible = events
        .iter()
        .filter(|event| !is_deleted_manual(event) && !is_untimed_manual(event))
        .collect::<Vec<_>>();
    let (manual_events, included): (Vec<&StoredLogEvent>, Vec<&StoredLogEvent>) = visible
        .iter()
        .copied()
        .filter(|event| !filters.excludes(event))
        .partition(|event| is_manual(event));
    let excluded_events = visible.len() - included.len() - manual_events.len();
    let manual_rows = manual_events
        .iter()
        .map(|event| manual_row(date, event))
        .collect::<Vec<_>>();
    let filtered = excluded_events > 0;

    let mut groups: BTreeMap<String, Vec<&StoredLogEvent>> = BTreeMap::new();
    for event in &included {
        let project = event_project(event);
        let work_item = event_work_item(event);
        groups
            .entry(row_key(&project, work_item.as_deref()))
            .or_default()
            .push(event);
    }

    // Gaps between consecutive events of one session, attributed to the later event's row.
    let mut sessions: BTreeMap<String, Vec<&StoredLogEvent>> = BTreeMap::new();
    for event in &included {
        let session = text_field(event, "session_id")
            .or_else(|| text_field(event, "task_id"))
            .map_or_else(|| format!("event:{}", event.id), str::to_owned);
        sessions
            .entry(format!("{}\u{1f}{session}", event.source))
            .or_default()
            .push(event);
    }
    let mut spans: BTreeMap<String, Vec<Span>> = BTreeMap::new();
    for events in sessions.values_mut() {
        events.sort_by_key(|event| event.timestamp);
        for pair in events.windows(2) {
            let (earlier, later) = (pair[0], pair[1]);
            let gap = later.timestamp - earlier.timestamp;
            if gap > chrono::Duration::zero() && gap <= chrono::Duration::minutes(IDLE_GAP_MINUTES)
            {
                let key = row_key(&event_project(later), event_work_item(later).as_deref());
                spans
                    .entry(key)
                    .or_default()
                    .push((earlier.timestamp, later.timestamp));
            }
        }
    }
    let observed_minutes = merge_minutes(spans.values().flatten().copied().collect());
    let day_ids = events
        .iter()
        .map(|event| event.id.as_str())
        .collect::<BTreeSet<_>>();

    let mut rows: Vec<TimeReportRow> = groups
        .into_iter()
        .map(|(key, mut events)| {
            events.sort_by_key(|event| event.timestamp);
            let ids = events
                .iter()
                .map(|event| event.id.as_str())
                .collect::<BTreeSet<_>>();
            let lifecycle_only = events.iter().all(|event| is_lifecycle_signal(event));
            let minutes = spans.get(&key).map(|spans| merge_minutes(spans.clone()));
            let note = (!filtered)
                .then_some(revision)
                .flatten()
                .and_then(|revision| note_description(revision, &ids, &day_ids));
            let mut flags = vec!["estimate"];
            if lifecycle_only {
                flags.push("lifecycle_only");
            }
            if note.is_none() {
                flags.push("no_daily_note");
            }
            if minutes.is_none_or(|minutes| minutes == 0) && !lifecycle_only {
                flags.push("no_span");
            }
            let (project, work_item) = key.split_once('\u{1f}').unwrap_or((&key, ""));
            TimeReportRow {
                key: key.clone(),
                date,
                project: project.to_owned(),
                work_item: (!work_item.is_empty()).then(|| work_item.to_owned()),
                description_source: if note.is_some() {
                    "daily_note"
                } else {
                    "activity"
                },
                description: note.unwrap_or_else(|| activity_description(&events)),
                observed_minutes: if lifecycle_only {
                    None
                } else {
                    minutes.or(Some(0))
                },
                first_seen: events
                    .first()
                    .map(|event| event.timestamp)
                    .unwrap_or_default(),
                last_seen: events
                    .last()
                    .map(|event| event.timestamp)
                    .unwrap_or_default(),
                event_ids: events.iter().map(|event| event.id.clone()).collect(),
                flags,
                override_minutes: None,
                override_description: None,
                manual: false,
                space_path: Vec::new(),
            }
        })
        .collect();
    rows.extend(manual_rows);
    TimeReportDay {
        reviewed_revision_number: None,
        current_revision_number: None,
        date,
        rows,
        observed_minutes,
        excluded_events,
        truncated,
    }
}

impl Store {
    pub fn time_report(
        &self,
        workspace_id: &str,
        timezone: &str,
        from: NaiveDate,
        to: NaiveDate,
        filters: PeriodFilters,
    ) -> Result<TimeReport> {
        ensure!(from <= to, "from must not be after to");
        ensure!(
            (to - from).num_days() < MAX_PERIOD_DAYS,
            "a time report covers at most {MAX_PERIOD_DAYS} days"
        );
        let conn = self.connect()?;
        let snapshot = space::snapshot(self, workspace_id)?;
        let mut days = Vec::new();
        let mut date = from;
        while date <= to {
            let skip =
                filters.weekdays_only && matches!(date.weekday(), Weekday::Sat | Weekday::Sun);
            if !skip {
                let window = resolve_day(date, timezone)?;
                let events =
                    self.get_events_between(window.start_utc, window.end_utc, MAX_EVENTS_PER_DAY)?;
                let revision = conn
                    .query_row(
                        "SELECT COALESCE((SELECT content_json FROM daily_revision_reviews WHERE workspace_id=?1 AND local_date=?2 ORDER BY reviewed_at DESC,rowid DESC LIMIT 1),p.content_json) FROM daily_days d JOIN proposal_revisions p ON p.id = d.current_revision_id WHERE d.workspace_id = ?1 AND d.local_date = ?2",
                        params![workspace_id, date.to_string()],
                        |row| row.get::<_, String>(0),
                    )
                    .optional()?
                    .and_then(|json| serde_json::from_str::<Value>(&json).ok());
                let mut day = build_day(
                    date,
                    &events.events,
                    revision.as_ref(),
                    &filters,
                    events.truncated,
                );
                let identities: Option<(u64,Option<u64>)>=conn.query_row("SELECT p.revision_number,(SELECT r.revision_number FROM daily_revision_reviews v JOIN proposal_revisions r ON r.id=v.revision_id WHERE v.workspace_id=?1 AND v.local_date=?2 ORDER BY v.reviewed_at DESC,v.rowid DESC LIMIT 1) FROM daily_days d JOIN proposal_revisions p ON p.id=d.current_revision_id WHERE d.workspace_id=?1 AND d.local_date=?2",params![workspace_id,date.to_string()],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
                if let Some((current, reviewed)) = identities {
                    day.current_revision_number = Some(current);
                    day.reviewed_revision_number = reviewed;
                }
                assign_space_paths(&mut day, &events.events, &snapshot);
                let mut statement = conn.prepare(
                    "SELECT row_key, minutes, description FROM time_report_overrides WHERE workspace_id = ?1 AND local_date = ?2",
                )?;
                let overrides = statement
                    .query_map(params![workspace_id, date.to_string()], |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, Option<i64>>(1)?,
                            row.get::<_, Option<String>>(2)?,
                        ))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                for (key, minutes, description) in overrides {
                    if let Some(row) = day.rows.iter_mut().find(|row| row.key == key) {
                        row.override_minutes = minutes;
                        row.override_description = description;
                    } else {
                        // Attribution changed after the owner edited this row: keep
                        // their values visible instead of dropping them.
                        let (project, work_item) =
                            key.split_once('\u{1f}').unwrap_or((key.as_str(), ""));
                        let at = window.start_utc;
                        day.rows.push(TimeReportRow {
                            key: key.clone(),
                            date,
                            project: project.to_owned(),
                            work_item: (!work_item.is_empty()).then(|| work_item.to_owned()),
                            description: String::new(),
                            description_source: "owner",
                            observed_minutes: None,
                            first_seen: at,
                            last_seen: at,
                            event_ids: Vec::new(),
                            flags: vec!["orphaned"],
                            override_minutes: minutes,
                            override_description: description,
                            manual: false,
                            space_path: Vec::new(),
                        });
                    }
                }
                if !day.rows.is_empty() || day.excluded_events > 0 {
                    days.push(day);
                }
            }
            date = date.succ_opt().expect("calendar date has a successor");
        }
        Ok(TimeReport {
            from,
            to,
            timezone: timezone.to_owned(),
            filters,
            idle_gap_minutes: IDLE_GAP_MINUTES,
            days,
        })
    }

    /// Save or clear the owner's hours/description for one row. Evidence is untouched.
    pub fn save_time_report_override(
        &self,
        workspace_id: &str,
        date: NaiveDate,
        row_key: &str,
        minutes: Option<i64>,
        description: Option<&str>,
    ) -> Result<()> {
        ensure!(
            !row_key.is_empty() && row_key.len() <= 400,
            "row key is invalid"
        );
        ensure!(
            minutes.is_none_or(|minutes| (0..=24 * 60).contains(&minutes)),
            "minutes must be between 0 and 1440"
        );
        let description = description.map(str::trim).filter(|text| !text.is_empty());
        ensure!(
            description.is_none_or(|text| text.chars().count() <= 2000),
            "description is longer than 2000 characters"
        );
        let conn = self.connect()?;
        if minutes.is_none() && description.is_none() {
            conn.execute(
                "DELETE FROM time_report_overrides WHERE workspace_id = ?1 AND local_date = ?2 AND row_key = ?3",
                params![workspace_id, date.to_string(), row_key],
            )?;
        } else {
            conn.execute(
                "INSERT INTO time_report_overrides(workspace_id, local_date, row_key, minutes, description, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT(workspace_id, local_date, row_key) DO UPDATE SET minutes = excluded.minutes, description = excluded.description, updated_at = excluded.updated_at",
                params![workspace_id, date.to_string(), row_key, minutes, description, Utc::now().to_rfc3339()],
            )?;
        }
        Ok(())
    }
}

/// CSV with the owner's overrides applied; hours are rounded to quarter hours.
pub fn to_csv(report: &TimeReport) -> String {
    fn cell(value: &str) -> String {
        let value = if value.starts_with(['=', '+', '-', '@']) {
            format!("'{value}")
        } else {
            value.to_owned()
        };
        if value.contains([',', '"', '\n', '\r']) {
            format!("\"{}\"", value.replace('"', "\"\""))
        } else {
            value
        }
    }
    // The byte-order mark lets Excel open non-ASCII text (å, ä, ö) correctly.
    let mut out =
        String::from("\u{feff}date,space,project,work_item,hours,hours_source,description\n");
    for day in &report.days {
        for row in day
            .rows
            .iter()
            .filter(|row| row.override_minutes.is_some() || !row.flags.contains(&"lifecycle_only"))
        {
            let (minutes, source) = match (row.override_minutes, row.observed_minutes) {
                (Some(minutes), _) => (Some(minutes), "owner"),
                (None, Some(minutes)) if row.manual => (Some(minutes), "manual"),
                (None, Some(minutes)) => (Some(minutes), "estimate"),
                (None, None) => (None, "none"),
            };
            let hours = minutes.map_or_else(String::new, |minutes| {
                format!("{:.2}", ((minutes as f64) / 15.0).round() / 4.0)
            });
            let description = row
                .override_description
                .as_deref()
                .unwrap_or(&row.description);
            let space = if row.space_path.is_empty() {
                "Other".to_owned()
            } else {
                row.space_path.join(" > ")
            };
            out.push_str(&format!(
                "{},{},{},{},{},{},{}\n",
                row.date,
                cell(&space),
                cell(&row.project),
                cell(row.work_item.as_deref().unwrap_or("")),
                hours,
                source,
                cell(description)
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Map, json};

    fn event(id: &str, at: &str, source: &str, message: &str, metadata: Value) -> StoredLogEvent {
        let timestamp = DateTime::parse_from_rfc3339(at)
            .unwrap()
            .with_timezone(&Utc);
        StoredLogEvent {
            id: id.to_owned(),
            received_at: timestamp,
            timestamp,
            source: source.to_owned(),
            level: "info".to_owned(),
            message: message.to_owned(),
            metadata: metadata.as_object().cloned().unwrap_or_else(Map::new),
            fingerprint: None,
            truncated: false,
            reviewed: false,
        }
    }

    fn date() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 11, 4).unwrap()
    }

    #[test]
    fn overlapping_sessions_count_once_and_idle_gaps_split() {
        let meta =
            |session: &str| json!({"session_id": session, "repo": "SweetOne", "work_item": 57418});
        let events = vec![
            event(
                "a1",
                "2026-11-04T08:00:00Z",
                "codex/a",
                "Started",
                meta("s1"),
            ),
            event(
                "a2",
                "2026-11-04T08:20:00Z",
                "codex/a",
                "Fixed autosave",
                meta("s1"),
            ),
            event(
                "a3",
                "2026-11-04T08:40:00Z",
                "codex/a",
                "Tests pass",
                meta("s1"),
            ),
            // Lunch: 80 minutes idle, not counted.
            event(
                "a4",
                "2026-11-04T10:00:00Z",
                "codex/a",
                "Deployed",
                meta("s1"),
            ),
            // A parallel agent on the same work item overlaps 08:10–08:30.
            event(
                "b1",
                "2026-11-04T08:10:00Z",
                "codex/b",
                "Reviewed",
                meta("s2"),
            ),
            event(
                "b2",
                "2026-11-04T08:30:00Z",
                "codex/b",
                "Review done",
                meta("s2"),
            ),
        ];
        let day = build_day(date(), &events, None, &PeriodFilters::default(), false);
        assert_eq!(day.rows.len(), 1);
        let row = &day.rows[0];
        assert_eq!(row.project, "SweetOne");
        assert_eq!(row.work_item.as_deref(), Some("57418"));
        assert_eq!(row.observed_minutes, Some(40));
        assert_eq!(day.observed_minutes, 40);
        assert!(row.flags.contains(&"estimate"));
        assert!(row.description.contains("Deployed"));
        let long = first_sentence(
            "published two fixtures in the visible CRM. Swagger verified typed discovery, evaluate and replay",
        );
        assert_eq!(long, "Published two fixtures in the visible CRM.");
        assert!(clip(&"word ".repeat(60), 40).ends_with("word…"));
    }

    #[test]
    fn event_project_prefers_repo_over_product_and_falls_back_to_source() {
        let with_repo_and_product = event(
            "e1",
            "2026-11-04T08:00:00Z",
            "codex/a",
            "Work",
            json!({"repo": "SweetOne", "product": "Sweet Forms"}),
        );
        assert_eq!(event_project(&with_repo_and_product), "SweetOne");

        let source_only = event(
            "e2",
            "2026-11-04T08:00:00Z",
            "codex/fedora",
            "Work",
            json!({}),
        );
        assert_eq!(event_project(&source_only), "codex");
    }

    #[test]
    fn reviewed_recap_preserves_row_attribution_and_unreviewed_fallback() {
        let events = vec![
            event(
                "r1",
                "2026-11-04T10:00:00Z",
                "codex/test",
                "Original work",
                json!({"repo":"app","work_item":"42"}),
            ),
            event(
                "r2",
                "2026-11-04T10:10:00Z",
                "codex/test",
                "Other work",
                json!({"repo":"other"}),
            ),
        ];
        let mut content = json!({"workstreams":[{"evidence_event_ids":["r1"],"outcome":[{"text":"Legacy description"}]}],"recap":{"topics":[{"done":{"text":"Reviewed description","evidence_event_ids":["r1"]}}]}});
        let legacy = build_day(
            date(),
            &events,
            Some(&content),
            &PeriodFilters::default(),
            false,
        );
        assert_eq!(
            legacy
                .rows
                .iter()
                .find(|r| r.project == "app")
                .unwrap()
                .description,
            "Legacy description"
        );
        content["_reviewed_projection"] = json!(true);
        let reviewed = build_day(
            date(),
            &events,
            Some(&content),
            &PeriodFilters::default(),
            false,
        );
        let row = reviewed.rows.iter().find(|r| r.project == "app").unwrap();
        assert_eq!(row.description, "Reviewed description");
        assert_eq!(
            row.key,
            legacy.rows.iter().find(|r| r.project == "app").unwrap().key
        );
        assert_eq!(
            row.observed_minutes,
            legacy
                .rows
                .iter()
                .find(|r| r.project == "app")
                .unwrap()
                .observed_minutes
        );
        assert_ne!(
            reviewed
                .rows
                .iter()
                .find(|r| r.project == "other")
                .unwrap()
                .description,
            "Reviewed description"
        );
    }

    #[test]
    fn lifecycle_only_rows_get_no_time_and_note_text_is_used_when_unfiltered() {
        let events = vec![
            event(
                "p1",
                "2026-11-04T09:00:00Z",
                "claude-code/f",
                "Claude Code session started",
                json!({"session_id": "c", "project": "tools", "event_type": "start"}),
            ),
            event(
                "p2",
                "2026-11-04T09:20:00Z",
                "claude-code/f",
                "Claude Code turn completed",
                json!({"session_id": "c", "project": "tools"}),
            ),
            event(
                "w1",
                "2026-11-04T10:00:00Z",
                "codex/a",
                "Fixed export",
                json!({"session_id": "x", "repo": "app"}),
            ),
            event(
                "w2",
                "2026-11-04T10:15:00Z",
                "codex/a",
                "Export tests pass",
                json!({"session_id": "x", "repo": "app"}),
            ),
        ];
        let revision = json!({"workstreams": [{"title": "Export", "evidence_event_ids": ["w2"], "outcome": [{"text": "Fixed the export timeout."}]}]});
        let day = build_day(
            date(),
            &events,
            Some(&revision),
            &PeriodFilters::default(),
            false,
        );
        let tools = day.rows.iter().find(|row| row.project == "tools").unwrap();
        assert_eq!(tools.observed_minutes, None);
        assert!(tools.flags.contains(&"lifecycle_only"));
        let app = day.rows.iter().find(|row| row.project == "app").unwrap();
        assert_eq!(app.observed_minutes, Some(15));
        assert_eq!(app.description, "Fixed the export timeout.");
        assert_eq!(app.description_source, "daily_note");
    }

    #[test]
    fn shared_workstreams_do_not_leak_into_another_projects_row() {
        let events = vec![
            event(
                "a",
                "2026-11-04T10:00:00Z",
                "codex/a",
                "Fixed app export",
                json!({"repo": "app"}),
            ),
            event(
                "t",
                "2026-11-04T11:00:00Z",
                "codex/a",
                "Tuned tools cache",
                json!({"repo": "tools"}),
            ),
        ];
        let revision = json!({"workstreams": [
            {"title": "Both", "evidence_event_ids": ["a", "t"], "outcome": [{"text": "Fixed app export and tuned tools."}]},
            {"title": "App", "evidence_event_ids": ["a"], "outcome": [{"text": "Shipped the app export fix."}]}
        ]});
        let day = build_day(
            date(),
            &events,
            Some(&revision),
            &PeriodFilters::default(),
            false,
        );
        let app = day.rows.iter().find(|row| row.project == "app").unwrap();
        assert_eq!(app.description, "Shipped the app export fix.");
        let tools = day.rows.iter().find(|row| row.project == "tools").unwrap();
        assert_eq!(tools.description_source, "activity");
    }

    #[test]
    fn exclusions_remove_ids_and_keep_excluded_text_out_of_descriptions() {
        let events = vec![
            event(
                "l1",
                "2026-11-04T10:00:00Z",
                "codex/a",
                "Log inbox recap fix",
                json!({"repo": "log-inbox"}),
            ),
            event(
                "s1",
                "2026-11-04T11:00:00Z",
                "codex/a",
                "SCIM retry fixed",
                json!({"repo": "SweetOne"}),
            ),
        ];
        let revision = json!({"workstreams": [{"title": "Mixed", "evidence_event_ids": ["l1", "s1"], "outcome": [{"text": "Log inbox recap fix and SCIM retry."}]}]});
        let filters = PeriodFilters {
            exclude_projects: vec!["Log-Inbox".to_owned()],
            ..PeriodFilters::default()
        };
        let day = build_day(date(), &events, Some(&revision), &filters, false);
        assert_eq!(day.excluded_events, 1);
        assert_eq!(day.rows.len(), 1);
        let text = serde_json::to_string(&day).unwrap();
        assert!(!text.contains("l1"));
        assert!(!text.to_lowercase().contains("log inbox"));
        assert_eq!(day.rows[0].description_source, "activity");
    }

    #[test]
    fn csv_prefers_owner_values_rounds_hours_and_neutralizes_formulas() {
        let events = vec![
            event(
                "e1",
                "2026-11-04T10:00:00Z",
                "codex/a",
                "=cmd",
                json!({"session_id": "x", "repo": "app"}),
            ),
            event(
                "e2",
                "2026-11-04T10:50:00Z",
                "codex/a",
                "Done, \"quoted\"",
                json!({"session_id": "x", "repo": "app"}),
            ),
        ];
        let mut day = build_day(date(), &events, None, &PeriodFilters::default(), false);
        assert_eq!(day.rows[0].observed_minutes, Some(0));
        assert!(day.rows[0].flags.contains(&"no_span"));
        day.rows[0].override_minutes = Some(50);
        let report = TimeReport {
            from: date(),
            to: date(),
            timezone: "Europe/Stockholm".to_owned(),
            filters: PeriodFilters::default(),
            idle_gap_minutes: IDLE_GAP_MINUTES,
            days: vec![day],
        };
        let csv = to_csv(&report);
        assert!(
            csv.contains("2026-11-04,Other,app,,0.75,owner,\"Done, \"\"quoted\"\". =cmd.\""),
            "{csv}"
        );
    }

    #[test]
    fn manual_entries_count_fixed_minutes_outside_agent_spans() {
        let events = vec![
            event(
                "a1",
                "2026-11-04T08:00:00Z",
                "codex/a",
                "Started",
                json!({"session_id": "s1", "product": "Sweet CRM"}),
            ),
            event(
                "a2",
                "2026-11-04T08:20:00Z",
                "codex/a",
                "Fixed it",
                json!({"session_id": "s1", "product": "Sweet CRM"}),
            ),
            event(
                "m1",
                "2026-11-04T11:00:00Z",
                "owner/manual",
                "customer call",
                json!({"product": "Sweet CRM", "feature": "Onboarding", "space_path": ["Sweet CRM", "Onboarding"], "manual_minutes": 45, "event_type": "manual"}),
            ),
            event(
                "m2",
                "2026-11-04T11:00:00Z",
                "owner/manual",
                "undone",
                json!({"product": "Sweet CRM", "manual_minutes": 99, "manual_entry_deleted": true}),
            ),
        ];
        let mut day = build_day(date(), &events, None, &PeriodFilters::default(), false);
        assign_space_paths(&mut day, &events, &space::Snapshot::default());
        assert_eq!(day.observed_minutes, 20, "manual time is not agent time");
        assert_eq!(day.rows.len(), 2);
        let manual = day.rows.iter().find(|row| row.manual).unwrap();
        assert_eq!(manual.observed_minutes, Some(45));
        assert_eq!(manual.work_item.as_deref(), Some("Onboarding"));
        assert_eq!(manual.flags, vec!["manual"]);
        let agent = day.rows.iter().find(|row| !row.manual).unwrap();
        assert_eq!(agent.observed_minutes, Some(20));
        let report = TimeReport {
            from: date(),
            to: date(),
            timezone: "UTC".to_owned(),
            filters: PeriodFilters::default(),
            idle_gap_minutes: IDLE_GAP_MINUTES,
            days: vec![day],
        };
        let csv = to_csv(&report);
        assert!(
            csv.contains("Sweet CRM > Onboarding,Sweet CRM,Onboarding,0.75,manual,customer call"),
            "{csv}"
        );
        assert!(csv.contains(",estimate,"), "{csv}");
    }

    #[test]
    fn notes_without_minutes_add_no_hours_and_no_row() {
        let events = vec![event(
            "n1",
            "2026-11-04T11:00:00Z",
            "owner/manual",
            "thought about pricing",
            json!({"product": "Sweet CRM", "event_type": "manual", "manual_date": "2026-11-04"}),
        )];
        let day = build_day(date(), &events, None, &PeriodFilters::default(), false);
        assert!(day.rows.is_empty());
        assert_eq!(day.observed_minutes, 0);
    }

    fn node(id: i64, parent: Option<i64>, kind: &str, name: &str) -> space::Node {
        space::Node {
            id,
            parent_id: parent,
            kind: kind.to_owned(),
            name: name.to_owned(),
            name_norm: space::normalize(name),
            created_at: "2026-01-01T00:00:00Z".to_owned(),
            is_new: false,
            origin: "written".to_owned(),
            has_body: false,
        }
    }

    fn snapshot() -> space::Snapshot {
        space::Snapshot {
            nodes: vec![
                node(1, None, "group", "Products"),
                node(2, Some(1), "product", "Sweet Next"),
                node(3, Some(2), "feature", "Chat"),
                node(4, Some(3), "feature", "Search"),
                node(5, None, "product", "Log Inbox"),
            ],
            ..Default::default()
        }
    }

    #[test]
    fn rows_get_their_space_path_and_unknown_products_are_other() {
        let at = |id: &str, time: &str, meta: Value| {
            event(
                id,
                &format!("2026-11-04T{time}:00Z"),
                "codex/a",
                "work",
                meta,
            )
        };
        let events = vec![
            at(
                "a",
                "08:00",
                json!({"session_id": "1", "product": "Sweet Next", "feature": "Search"}),
            ),
            at(
                "b",
                "08:20",
                json!({"session_id": "1", "product": "Sweet Next", "feature": "Search"}),
            ),
            at(
                "c",
                "09:00",
                json!({"session_id": "2", "product": "log inbox"}),
            ),
            at(
                "d",
                "10:00",
                json!({"session_id": "3", "product": "Mystery"}),
            ),
            at("e", "11:00", json!({"session_id": "4"})),
            event(
                "m",
                "2026-11-04T12:00:00Z",
                "owner/manual",
                "call",
                json!({"product": "Gone", "space_path": ["Gone", "Page"], "manual_minutes": 30}),
            ),
        ];
        let mut day = build_day(date(), &events, None, &PeriodFilters::default(), false);
        assign_space_paths(&mut day, &events, &snapshot());
        let path = |project: &str| {
            day.rows
                .iter()
                .find(|row| row.project == project)
                .unwrap()
                .space_path
                .clone()
        };
        assert_eq!(
            path("Sweet Next"),
            ["Sweet Next", "Chat", "Search"],
            "groups are skipped"
        );
        assert_eq!(path("log inbox"), ["Log Inbox"]);
        assert!(path("Mystery").is_empty(), "unknown product is Other");
        assert!(path("codex").is_empty(), "no product is Other");
        assert_eq!(
            path("Gone"),
            ["Gone", "Page"],
            "typed path kept for manual entries"
        );
    }

    #[test]
    fn week_sums_per_space_use_owner_hours_and_count_other() {
        let at = |id: &str, hour: &str, session: &str, meta: Value| {
            event(id, &format!("2026-11-04T{hour}:00Z"), "codex/a", "work", {
                let mut meta = meta;
                meta["session_id"] = json!(session);
                meta
            })
        };
        let day = |date: &str, events: Vec<StoredLogEvent>, owner: Option<i64>| {
            let date = NaiveDate::parse_from_str(date, "%Y-%m-%d").unwrap();
            let mut day = build_day(date, &events, None, &PeriodFilters::default(), false);
            assign_space_paths(&mut day, &events, &snapshot());
            if let Some(minutes) = owner {
                day.rows[0].override_minutes = Some(minutes);
            }
            day
        };
        let chat = json!({"product": "Sweet Next", "feature": "Chat"});
        let days = [
            day(
                "2026-11-02",
                vec![
                    at("a", "08:00", "1", chat.clone()),
                    at("b", "09:00", "1", chat.clone()),
                ],
                None,
            ),
            day(
                "2026-11-03",
                vec![
                    at("c", "08:00", "2", chat.clone()),
                    at("d", "08:30", "2", chat.clone()),
                ],
                Some(120),
            ),
            day(
                "2026-11-04",
                vec![
                    at("e", "08:00", "3", json!({"session_id": "3"})),
                    at("f", "08:15", "3", json!({})),
                ],
                None,
            ),
        ];
        let mut sums: BTreeMap<Vec<String>, i64> = BTreeMap::new();
        for row in days.iter().flat_map(|day| &day.rows) {
            *sums.entry(row.space_path.clone()).or_default() += row.minutes().unwrap_or(0);
        }
        // Monday: the 60 minute gap is idle (0). Tuesday: owner says 120. Wednesday: 15 in Other.
        assert_eq!(sums[&vec!["Sweet Next".to_owned(), "Chat".to_owned()]], 120);
        assert_eq!(sums[&Vec::<String>::new()], 15);
    }
}
