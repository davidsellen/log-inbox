//! Time the owner adds by hand ("quick add"). A line such as
//! `[Sweet CRM › Onboarding] customer call 45m yesterday` is parsed with strict
//! rules, stored as a normal `owner/manual` event and counted in the time
//! report as fixed minutes (never merged with observed agent spans).

use crate::{
    daily::resolve_local_time,
    models::{LogEventInput, StoredLogEvent},
    store::Store,
};
use anyhow::{Context, Result, bail, ensure};
use chrono::{Datelike, Duration, NaiveDate, NaiveTime, Weekday};
use regex::Regex;
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::sync::OnceLock;

pub const MANUAL_SOURCE: &str = "owner/manual";
pub const MAX_MINUTES: i64 = 24 * 60;
const MAX_DEPTH: usize = 8;
const MAX_NAME_CHARS: usize = 60;
const MAX_DESCRIPTION_CHARS: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ParsedEntry {
    pub date: NaiveDate,
    /// `None` for a note without a duration (never counted as time).
    pub minutes: Option<i64>,
    /// Product first, then one name per level below it. May be empty.
    pub path: Vec<String>,
    pub description: String,
    /// The day word found in the line, if any.
    pub date_word: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FoundDuration {
    start: usize,
    end: usize,
    minutes: i64,
}

fn duration_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)(\d+(?:[.,]\d+)?)\s*(?:timmar|tim|hours?|hrs?|h)(?:(\d{1,2})|\s(\d{1,2})\s?m(?:in)?)?|(\d+)\s*(?:minutes?|mins?|m)",
        )
        .expect("duration pattern is valid")
    })
}

fn date_word_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)\b(yesterday|today|mon(?:day)?|tue(?:s|sday)?|wed(?:nesday)?|thu(?:r|rs|rsday)?|fri(?:day)?|sat(?:urday)?|sun(?:day)?)\b",
        )
        .expect("date word pattern is valid")
    })
}

/// Every duration in `text`. A duration must start at a word boundary and not
/// run into letters (`5mb`) or more digits.
fn find_durations(text: &str) -> Vec<FoundDuration> {
    duration_regex()
        .captures_iter(text)
        .filter_map(|caps| {
            let whole = caps.get(0)?;
            let before = text[..whole.start()].chars().next_back();
            if before.is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | ',')) {
                return None;
            }
            let after = text[whole.end()..].chars().next();
            if after.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                return None;
            }
            let minutes = if let Some(minutes) = caps.get(4) {
                minutes.as_str().parse::<f64>().ok()?
            } else {
                let hours = caps
                    .get(1)?
                    .as_str()
                    .replace(',', ".")
                    .parse::<f64>()
                    .ok()?;
                let extra = caps
                    .get(2)
                    .or_else(|| caps.get(3))
                    .and_then(|m| m.as_str().parse::<f64>().ok())
                    .unwrap_or(0.0);
                hours * 60.0 + extra
            };
            Some(FoundDuration {
                start: whole.start(),
                end: whole.end(),
                minutes: minutes.round() as i64,
            })
        })
        .collect()
}

/// The one duration in `text`, in minutes. `Ok(None)` when there is none
/// (`sprint 5`); an error when there are two or more, or it is out of range.
pub fn parse_duration(text: &str) -> Result<Option<i64>> {
    let found = find_durations(text);
    match found.as_slice() {
        [] => Ok(None),
        [one] => {
            ensure!(one.minutes > 0, "A duration must be longer than zero");
            ensure!(
                one.minutes <= MAX_MINUTES,
                "A single entry can be at most 24 hours"
            );
            Ok(Some(one.minutes))
        }
        many => bail!(
            "Found {} durations ({}); keep only one",
            many.len(),
            many.iter()
                .map(|d| text[d.start..d.end].trim().to_owned())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn weekday_of(word: &str) -> Option<Weekday> {
    Some(match word.get(..3)?.to_lowercase().as_str() {
        "mon" => Weekday::Mon,
        "tue" => Weekday::Tue,
        "wed" => Weekday::Wed,
        "thu" => Weekday::Thu,
        "fri" => Weekday::Fri,
        "sat" => Weekday::Sat,
        "sun" => Weekday::Sun,
        _ => return None,
    })
}

/// The date a day word stands for, counted back from `today`: `yesterday`,
/// `today`, or a weekday name meaning its most recent past occurrence (the
/// same weekday as today means a week ago).
pub fn resolve_date_word(word: &str, today: NaiveDate) -> Option<NaiveDate> {
    match word.to_lowercase().as_str() {
        "today" => Some(today),
        "yesterday" => Some(today - Duration::days(1)),
        _ => {
            let target = weekday_of(word)?;
            let back =
                (today.weekday().num_days_from_monday() + 7 - target.num_days_from_monday()) % 7;
            Some(today - Duration::days(if back == 0 { 7 } else { back } as i64))
        }
    }
}

fn clean_name(name: &str) -> Result<String> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    ensure!(!name.is_empty(), "A product or feature name is empty");
    ensure!(
        name.chars().count() <= MAX_NAME_CHARS,
        "A name is longer than {MAX_NAME_CHARS} characters"
    );
    ensure!(
        !name.contains(['[', ']', '›', '/']),
        "Names cannot contain [ ] / or ›"
    );
    Ok(name)
}

pub fn clean_path(path: &[String]) -> Result<Vec<String>> {
    ensure!(path.len() <= MAX_DEPTH, "The path is too deep");
    path.iter().map(|name| clean_name(name)).collect()
}

fn clean_description(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    text.chars().take(MAX_DESCRIPTION_CHARS).collect()
}

/// Parse a quick-add line. `today` is the owner's local date. `date` (when
/// given) wins over a day word in the line.
pub fn parse_line(line: &str, today: NaiveDate, date: Option<NaiveDate>) -> Result<ParsedEntry> {
    parse_line_with(line, today, date, true)
}

/// Like `parse_line`. With `require_duration` false the duration is optional
/// and a line without one becomes a note that adds no time.
pub fn parse_line_with(
    line: &str,
    today: NaiveDate,
    date: Option<NaiveDate>,
    require_duration: bool,
) -> Result<ParsedEntry> {
    let mut rest = line.to_owned();
    let mut path = Vec::new();
    if let Some(open) = rest.find('[') {
        let close = rest[open..]
            .find(']')
            .map(|i| open + i)
            .context("The product tag is missing its closing ]")?;
        let inner = rest[open + 1..close].to_owned();
        rest.replace_range(open..=close, " ");
        if !inner.trim().is_empty() {
            path = clean_path(
                &inner
                    .split(['›', '/'])
                    .map(str::to_owned)
                    .collect::<Vec<_>>(),
            )?;
        }
    }
    let minutes = parse_duration(&rest)?;
    if minutes.is_none() && require_duration {
        bail!("Add a duration like 45m");
    }
    if let Some(found) = find_durations(&rest).first() {
        rest.replace_range(found.start..found.end, " ");
    }
    let mut date_word = None;
    // An explicit date wins, so a day word is then just part of the text.
    if date.is_none()
        && let Some(found) = date_word_regex().find(&rest)
    {
        date_word = Some(found.as_str().to_lowercase());
        rest.replace_range(found.range(), " ");
    }
    let resolved = match (date, &date_word) {
        (Some(date), _) => date,
        (None, Some(word)) => resolve_date_word(word, today).context("Unknown day word")?,
        (None, None) => today,
    };
    ensure!(resolved <= today, "An entry cannot be dated in the future");
    let description = clean_description(&rest);
    ensure!(
        minutes.is_some() || !description.is_empty(),
        "A note needs some text"
    );
    Ok(ParsedEntry {
        date: resolved,
        minutes,
        path,
        description,
        date_word,
    })
}

/// Validate a structured entry (`{date, minutes, path, description}`).
pub fn parse_structured(
    date: NaiveDate,
    minutes: i64,
    path: &[String],
    description: &str,
    today: NaiveDate,
) -> Result<ParsedEntry> {
    ensure!(minutes > 0, "A duration must be longer than zero");
    parse_structured_note(date, Some(minutes), path, description, today)
}

/// Like `parse_structured`, but `minutes` may be absent (a note).
pub fn parse_structured_note(
    date: NaiveDate,
    minutes: Option<i64>,
    path: &[String],
    description: &str,
    today: NaiveDate,
) -> Result<ParsedEntry> {
    if let Some(minutes) = minutes {
        ensure!(minutes > 0, "A duration must be longer than zero");
        ensure!(
            minutes <= MAX_MINUTES,
            "A single entry can be at most 24 hours"
        );
    } else {
        ensure!(
            !clean_description(description).is_empty(),
            "A note needs some text"
        );
    }
    ensure!(date <= today, "An entry cannot be dated in the future");
    Ok(ParsedEntry {
        date,
        minutes,
        path: clean_path(path)?,
        description: clean_description(description),
        date_word: None,
    })
}

/// An `owner/manual` event: a note or time the owner typed in.
pub fn is_owner_note(event: &StoredLogEvent) -> bool {
    event.source == MANUAL_SOURCE
}

impl Store {
    /// Store a parsed entry as an `owner/manual` event at 12:00 local on its
    /// day. Space grows or resolves the product and path as for any event.
    pub fn add_manual_entry(
        &self,
        workspace_id: &str,
        timezone: &str,
        entry: &ParsedEntry,
    ) -> Result<StoredLogEvent> {
        let input = self.manual_event_input(workspace_id, timezone, entry, None)?;
        self.insert_event(input)
    }

    fn manual_event_input(
        &self,
        workspace_id: &str,
        timezone: &str,
        entry: &ParsedEntry,
        supersedes: Option<&str>,
    ) -> Result<LogEventInput> {
        let timestamp = resolve_local_time(
            entry.date,
            NaiveTime::from_hms_opt(12, 0, 0).expect("noon is valid"),
            timezone,
        )?;
        if !entry.path.is_empty() {
            crate::space::ensure_path(self, workspace_id, &entry.path)?;
        }
        let mut metadata = Map::new();
        if let Some(product) = entry.path.first() {
            metadata.insert("product".into(), json!(product));
            if entry.path.len() > 1 {
                metadata.insert("feature".into(), json!(entry.path.last()));
            }
            metadata.insert("space_path".into(), json!(entry.path));
        }
        if let Some(minutes) = entry.minutes {
            metadata.insert("manual_minutes".into(), json!(minutes));
        }
        // The owner's local day, so Daily finds the note without time zones.
        metadata.insert("manual_date".into(), json!(entry.date.to_string()));
        metadata.insert("event_type".into(), json!("manual"));
        if let Some(old) = supersedes {
            metadata.insert("supersedes".into(), json!(old));
        }
        let message = if entry.description.is_empty() {
            if entry.minutes.is_some() {
                "Manual time entry".to_owned()
            } else {
                "Note".to_owned()
            }
        } else {
            entry.description.clone()
        };
        Ok(LogEventInput {
            source: MANUAL_SOURCE.to_owned(),
            level: Some("info".to_owned()),
            timestamp: Some(timestamp),
            message,
            metadata: Some(metadata),
            fingerprint: None,
        })
    }

    /// Edit a manual entry without rewriting it: a new event records
    /// `supersedes: <old id>`, the old one is removed or hidden in the same
    /// transaction, and time report overrides move to the new row. Returns
    /// `None` when there is no such entry; nothing changes on failure.
    pub fn update_manual_entry(
        &self,
        workspace_id: &str,
        timezone: &str,
        old_id: &str,
        entry: &ParsedEntry,
    ) -> Result<Option<StoredLogEvent>> {
        let input = self.manual_event_input(workspace_id, timezone, entry, Some(old_id))?;
        let mut conn = self.connect()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let Some((source, metadata_json)) = tx
            .query_row(
                "SELECT source, metadata_json FROM log_events WHERE id = ?1",
                params![old_id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?
        else {
            return Ok(None);
        };
        ensure!(
            source == MANUAL_SOURCE,
            "Only entries added by hand can be edited"
        );
        let old_metadata: Map<String, Value> =
            serde_json::from_str(&metadata_json).unwrap_or_default();
        if old_metadata.get("manual_entry_deleted") == Some(&Value::Bool(true)) {
            return Ok(None);
        }
        let new_id = Self::insert_event_in(&tx, input)?;
        remove_manual_event(&tx, old_id, old_metadata)?;
        // Overrides are keyed `<project>\u{1f}<path>\u{1f}manual:<id>`.
        let new_key = {
            let stored_metadata: Map<String, Value> = tx.query_row(
                "SELECT metadata_json FROM log_events WHERE id = ?1",
                params![new_id],
                |row| Ok(serde_json::from_str(&row.get::<_, String>(0)?).unwrap_or_default()),
            )?;
            let now = chrono::Utc::now();
            crate::time_report::manual_row(
                entry.date,
                &StoredLogEvent {
                    id: new_id.clone(),
                    received_at: now,
                    timestamp: now,
                    source: MANUAL_SOURCE.to_owned(),
                    level: "info".to_owned(),
                    message: entry.description.clone(),
                    metadata: stored_metadata,
                    fingerprint: None,
                    truncated: false,
                    reviewed: false,
                },
            )
            .key
        };
        let suffix = format!("manual:{old_id}");
        let carried = {
            let mut statement = tx.prepare(
                "SELECT workspace_id, local_date, row_key, minutes, description, updated_at
                 FROM time_report_overrides
                 WHERE workspace_id = ?1 AND substr(row_key, -length(?2)) = ?2",
            )?;
            statement
                .query_map(params![workspace_id, suffix], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<i64>>(3)?,
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, String>(5)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        for (workspace, local_date, row_key, minutes, description, updated_at) in carried {
            tx.execute(
                "DELETE FROM time_report_overrides WHERE workspace_id = ?1 AND local_date = ?2 AND row_key = ?3",
                params![workspace, local_date, row_key],
            )?;
            tx.execute(
                "INSERT OR REPLACE INTO time_report_overrides(workspace_id, local_date, row_key, minutes, description, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![workspace, entry.date.to_string(), new_key, minutes, description, updated_at],
            )?;
        }
        tx.commit()?;
        drop(conn);
        let stored = self.get_event(&new_id)?.context("updated event missing")?;
        if let Err(error) = self.grow_space(&stored) {
            tracing::warn!(%error, event_id = %stored.id, "space could not record this event");
        }
        Ok(Some(stored))
    }

    /// Undo a quick-add. Only `owner/manual` events can be removed. An event
    /// that evidence already refers to is hidden with `manual_entry_deleted`
    /// instead of being deleted. Returns false when there is no such entry.
    pub fn delete_manual_entry(&self, event_id: &str) -> Result<bool> {
        let conn = self.connect()?;
        let Some((source, metadata_json)) = conn
            .query_row(
                "SELECT source, metadata_json FROM log_events WHERE id = ?1",
                params![event_id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?
        else {
            return Ok(false);
        };
        ensure!(
            source == MANUAL_SOURCE,
            "Only entries added by hand can be removed"
        );
        let metadata: Map<String, Value> = serde_json::from_str(&metadata_json)?;
        remove_manual_event(&conn, event_id, metadata)?;
        Ok(true)
    }
}

/// Delete an `owner/manual` event, or hide it with `manual_entry_deleted` when
/// evidence still refers to it.
fn remove_manual_event(
    conn: &rusqlite::Connection,
    event_id: &str,
    mut metadata: Map<String, Value>,
) -> Result<()> {
    if conn
        .execute("DELETE FROM log_events WHERE id = ?1", params![event_id])
        .is_ok()
    {
        return Ok(());
    }
    metadata.insert("manual_entry_deleted".into(), Value::Bool(true));
    conn.execute(
        "UPDATE log_events SET metadata_json = ?1 WHERE id = ?2",
        params![serde_json::to_string(&metadata)?, event_id],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn duration_table() {
        for (text, minutes) in [
            ("45m", 45),
            ("1h30", 90),
            ("1,5 h", 90),
            ("90 min", 90),
            ("2 tim", 120),
            ("1h 30m", 90),
            ("call 1.5h today", 90),
            ("3 hours", 180),
        ] {
            assert_eq!(parse_duration(text).unwrap(), Some(minutes), "{text}");
        }
        assert_eq!(parse_duration("sprint 5").unwrap(), None);
        assert_eq!(parse_duration("5mb upload").unwrap(), None);
        assert!(parse_duration("45m then 1h").is_err());
        assert!(parse_duration("0m").is_err());
        assert!(parse_duration("25h").is_err());
    }

    #[test]
    fn day_words_count_back_from_today() {
        let today = d(2026, 12, 4); // Friday
        assert_eq!(resolve_date_word("today", today), Some(today));
        assert_eq!(resolve_date_word("Yesterday", today), Some(d(2026, 12, 3)));
        assert_eq!(resolve_date_word("mon", today), Some(d(2026, 11, 30)));
        assert_eq!(resolve_date_word("thursday", today), Some(d(2026, 12, 3)));
        assert_eq!(resolve_date_word("fri", today), Some(d(2026, 11, 27)));
        assert_eq!(resolve_date_word("sun", today), Some(d(2026, 11, 29)));
    }

    #[test]
    fn line_parses_tag_duration_day_and_description() {
        let today = d(2026, 12, 4);
        let e = parse_line(
            "[Sweet CRM › Onboarding] customer call 45m yesterday",
            today,
            None,
        )
        .unwrap();
        assert_eq!(e.minutes, Some(45));
        assert_eq!(e.path, vec!["Sweet CRM", "Onboarding"]);
        assert_eq!(e.description, "customer call");
        assert_eq!(e.date, d(2026, 12, 3));
        let e = parse_line("[A/B/C] x 1h30", today, None).unwrap();
        assert_eq!(e.path, vec!["A", "B", "C"]);
        assert_eq!(e.date, today);
        assert!(parse_line("sprint 5", today, None).is_err());
        let note = parse_line_with("[Sweet CRM] sprint 5 planning", today, None, false).unwrap();
        let dated = parse_line_with("call yesterday", today, Some(today), false).unwrap();
        assert_eq!(dated.description, "call yesterday");
        assert_eq!(dated.date, today);
        assert_eq!(note.minutes, None);
        assert_eq!(note.description, "sprint 5 planning");
        assert!(parse_line_with("a 45m b 1h", today, None, false).is_err());
        assert!(parse_line("a 45m b 1h", today, None).is_err());
        assert!(parse_line("45m", today, Some(d(2026, 12, 9))).is_err());
    }

    fn edit_store() -> (Store, String, String) {
        let store = Store::open(
            std::env::temp_dir().join(format!("log-inbox-edit-{}.sqlite3", uuid::Uuid::new_v4())),
        )
        .expect("store opens");
        let profile = store
            .create_pending_workspace_profile("edit", "UTC", "Daily", "{date}.md", None, "markdown")
            .unwrap();
        let profile = store.activate_workspace_profile(&profile.id).unwrap();
        (store, profile.id, profile.timezone)
    }

    fn manual_rows(
        store: &Store,
        ws: &str,
        date: NaiveDate,
    ) -> Vec<crate::time_report::TimeReportRow> {
        store
            .time_report(ws, "UTC", date, date, Default::default())
            .unwrap()
            .days
            .into_iter()
            .flat_map(|day| day.rows)
            .filter(|row| row.manual)
            .collect()
    }

    #[test]
    fn editing_a_note_keeps_its_hour_override_and_does_not_duplicate() {
        let (store, ws, zone) = edit_store();
        let date = d(2026, 12, 3);
        let today = d(2026, 12, 4);
        let first = parse_line_with("[Sweet CRM] call 45m", today, Some(date), false).unwrap();
        let old = store.add_manual_entry(&ws, &zone, &first).unwrap();
        let row = manual_rows(&store, &ws, date).remove(0);
        store
            .save_time_report_override(&ws, date, &row.key, Some(50), Some("billed text"))
            .unwrap();
        let edited =
            parse_line_with("[Sweet CRM › Onboarding] call 1h", today, Some(date), false).unwrap();
        let new = store
            .update_manual_entry(&ws, &zone, &old.id, &edited)
            .unwrap()
            .unwrap();
        assert_eq!(new.metadata.get("supersedes"), Some(&json!(old.id)));
        assert!(store.get_event(&old.id).unwrap().is_none_or(|e| {
            e.metadata.get("manual_entry_deleted") == Some(&Value::Bool(true))
        }));
        let rows = manual_rows(&store, &ws, date);
        assert_eq!(rows.len(), 1, "no duplicate");
        assert_eq!(rows[0].override_minutes, Some(50));
        assert_eq!(rows[0].override_description.as_deref(), Some("billed text"));
        assert_eq!(rows[0].observed_minutes, Some(60));
        assert_eq!(rows[0].event_ids, vec![new.id.clone()]);
    }

    #[test]
    fn a_failed_edit_changes_nothing() {
        let (store, ws, zone) = edit_store();
        let date = d(2026, 12, 3);
        let today = d(2026, 12, 4);
        let first = parse_line_with("call 45m", today, Some(date), false).unwrap();
        let _old = store.add_manual_entry(&ws, &zone, &first).unwrap();
        let before = manual_rows(&store, &ws, date);
        // An unknown id is a no-op, and so is an entry the store rejects.
        assert!(
            store
                .update_manual_entry(&ws, &zone, "evt_missing", &first)
                .unwrap()
                .is_none()
        );
        let agent = store
            .insert_event(LogEventInput {
                source: "codex/test".into(),
                level: None,
                timestamp: None,
                message: "agent work".into(),
                metadata: None,
                fingerprint: None,
            })
            .unwrap();
        assert!(
            store
                .update_manual_entry(&ws, &zone, &agent.id, &first)
                .is_err()
        );
        let after = manual_rows(&store, &ws, date);
        assert_eq!(after.len(), 1);
        assert_eq!(before[0].key, after[0].key);
        let events: i64 = store
            .connect()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM log_events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(events, 2, "no new event was left behind");
    }
}
