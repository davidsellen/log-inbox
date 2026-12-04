//! "Start over": rebuild Space from events, with a snapshot to undo it.
//! Events are never modified; written pages are kept or moved to Recently removed.

use super::*;
use std::collections::{BTreeMap, BTreeSet};

/// A snapshot lives this long, then it is purged.
const SNAPSHOT_HOURS: i64 = 24;
/// Tidy actions that record merges and names the owner chose.
const CHOICE_ACTIONS: [&str; 4] = ["merge", "rename", "move", "learn_path"];

/// Tables a rebuild changes, in restore insert order, with how to select a
/// workspace's rows.
const TABLES: [(&str, &str); 7] = [
    ("space_nodes", "workspace_id=?1"),
    (
        "space_node_revisions",
        "node_id IN (SELECT id FROM space_nodes WHERE workspace_id=?1)",
    ),
    ("space_aliases", "workspace_id=?1"),
    ("space_path_rules", "workspace_id=?1"),
    ("space_tidy_log", "workspace_id=?1"),
    ("space_ignored", "workspace_id=?1"),
    ("space_hint_dismissals", "workspace_id=?1"),
];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StartOverCounts {
    /// Agent pages that are rebuilt from events.
    pub pages_to_rebuild: usize,
    pub events: usize,
    /// Pages the owner wrote or imported.
    pub written_pages: usize,
    /// Aliases, path rules and chosen merges or names.
    pub merges: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StartOverResult {
    pub snapshot_id: i64,
    pub counts: StartOverCounts,
    pub pages_created: usize,
    pub written_hidden: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotInfo {
    pub id: i64,
    pub created_at: String,
    pub expires_at: String,
    pub pages_rebuilt: i64,
    pub written_pages: i64,
    pub events: i64,
}

fn count(conn: &Connection, sql: &str, workspace: &str) -> Result<usize> {
    Ok(conn.query_row(sql, params![workspace], |r| r.get::<_, i64>(0))? as usize)
}

/// Agent pages a rebuild deletes. Pages with text, pages above anything kept,
/// pages that still carry a name rule (when merges are kept) and parents of
/// removed names stay.
fn plan_deletions(conn: &Connection, workspace: &str, keep_merges: bool) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare(
        "SELECT id,parent_id,origin,COALESCE(LENGTH(TRIM(body_md)),0)>0
         FROM space_nodes WHERE workspace_id=?1",
    )?;
    let rows = stmt
        .query_map(params![workspace], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<i64>>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, bool>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    let mut keep: BTreeSet<i64> = BTreeSet::new();
    for (id, _, origin, has_body) in &rows {
        if origin != "agent" || *has_body {
            keep.insert(*id);
        }
    }
    let mut extra = |sql: &str| -> Result<()> {
        let mut s = conn.prepare(sql)?;
        let found = s
            .query_map(params![workspace], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        keep.extend(found);
        Ok(())
    };
    extra("SELECT parent_id FROM space_ignored WHERE workspace_id=?1 AND parent_id IS NOT NULL")?;
    if keep_merges {
        extra("SELECT node_id FROM space_aliases WHERE workspace_id=?1 AND removed_at IS NULL")?;
        extra("SELECT node_id FROM space_path_rules WHERE workspace_id=?1 AND removed_at IS NULL")?;
    }
    let parents: BTreeMap<i64, Option<i64>> = rows.iter().map(|(i, p, _, _)| (*i, *p)).collect();
    let mut keep_all = keep.clone();
    for id in &keep {
        let mut cur = parents.get(id).copied().flatten();
        while let Some(p) = cur {
            if !keep_all.insert(p) {
                break;
            }
            cur = parents.get(&p).copied().flatten();
        }
    }
    Ok(rows
        .iter()
        .map(|(i, ..)| *i)
        .filter(|i| !keep_all.contains(i))
        .collect())
}

fn counts_in(conn: &Connection, workspace: &str, keep_merges: bool) -> Result<StartOverCounts> {
    let choices = CHOICE_ACTIONS.map(|a| format!("'{a}'")).join(",");
    let merges = count(
        conn,
        "SELECT COUNT(*) FROM space_aliases WHERE workspace_id=?1 AND removed_at IS NULL",
        workspace,
    )? + count(
        conn,
        "SELECT COUNT(*) FROM space_path_rules WHERE workspace_id=?1 AND removed_at IS NULL",
        workspace,
    )? + count(
        conn,
        &format!(
            "SELECT COUNT(*) FROM space_tidy_log WHERE workspace_id=?1 AND undone_at IS NULL
             AND action IN ({choices})"
        ),
        workspace,
    )?;
    Ok(StartOverCounts {
        pages_to_rebuild: plan_deletions(conn, workspace, keep_merges)?.len(),
        events: conn.query_row("SELECT COUNT(*) FROM log_events", [], |r| {
            r.get::<_, i64>(0)
        })? as usize,
        written_pages: count(
            conn,
            "SELECT COUNT(*) FROM space_nodes WHERE workspace_id=?1 AND archived_at IS NULL
             AND origin!='agent' AND kind!='group'",
            workspace,
        )?,
        merges,
    })
}

/// What a rebuild would do, without changing anything.
pub fn start_over_preview(
    store: &Store,
    workspace: &str,
    _keep_written: bool,
    keep_merges: bool,
) -> Result<StartOverCounts> {
    counts_in(&store.connect()?, workspace, keep_merges)
}

fn dump(conn: &Connection, table: &str, filter: &str, workspace: &str) -> Result<Vec<Value>> {
    use rusqlite::types::ValueRef;
    let mut stmt = conn.prepare(&format!("SELECT * FROM {table} WHERE {filter}"))?;
    let names: Vec<String> = stmt.column_names().iter().map(|s| s.to_string()).collect();
    let rows = stmt
        .query_map(params![workspace], |r| {
            let mut o = serde_json::Map::new();
            for (i, n) in names.iter().enumerate() {
                let v = match r.get_ref(i)? {
                    ValueRef::Null => Value::Null,
                    ValueRef::Integer(x) => json!(x),
                    ValueRef::Real(x) => json!(x),
                    ValueRef::Text(t) => json!(String::from_utf8_lossy(t)),
                    ValueRef::Blob(_) => Value::Null,
                };
                o.insert(n.clone(), v);
            }
            Ok(Value::Object(o))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn purge_expired(conn: &Connection) -> Result<()> {
    conn.execute(
        "DELETE FROM space_snapshots WHERE expires_at<=?1",
        params![now()],
    )?;
    Ok(())
}

/// Rebuild Space from events. Takes a snapshot first so it can be undone.
pub fn start_over(
    store: &Store,
    workspace: &str,
    keep_written: bool,
    keep_merges: bool,
) -> Result<StartOverResult> {
    // Same guard as the backfill and restore: one at a time.
    let _guard = REBUILD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut conn = store.connect()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    purge_expired(&tx)?;
    let counts = counts_in(&tx, workspace, keep_merges)?;

    // a. Snapshot first.
    let mut data = serde_json::Map::new();
    for (table, filter) in TABLES {
        data.insert(
            table.into(),
            Value::Array(dump(&tx, table, filter, workspace)?),
        );
    }
    data.insert(
        "space_backfill_state".into(),
        Value::Array(dump(
            &tx,
            "space_backfill_state",
            "workspace_id=?1",
            workspace,
        )?),
    );
    let created = Utc::now();
    tx.execute(
        "INSERT INTO space_snapshots(workspace_id,created_at,expires_at,data_json,
                                     pages_rebuilt,written_pages,events)
         VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![
            workspace,
            created.to_rfc3339(),
            (created + Duration::hours(SNAPSHOT_HOURS)).to_rfc3339(),
            Value::Object(data).to_string(),
            counts.pages_to_rebuild as i64,
            counts.written_pages as i64,
            counts.events as i64
        ],
    )?;
    let snapshot_id = tx.last_insert_rowid();

    // b. Delete agent pages, and what pointed at them.
    let doomed = plan_deletions(&tx, workspace, keep_merges)?;
    let doomed_set: BTreeSet<i64> = doomed.iter().copied().collect();
    if !keep_merges {
        tx.execute(
            "DELETE FROM space_aliases WHERE workspace_id=?1",
            params![workspace],
        )?;
        tx.execute(
            "DELETE FROM space_path_rules WHERE workspace_id=?1",
            params![workspace],
        )?;
        tx.execute(
            "DELETE FROM space_hint_dismissals WHERE workspace_id=?1",
            params![workspace],
        )?;
    }
    let tidy = {
        let mut s = tx.prepare(
            "SELECT id,action,node_id,payload_json FROM space_tidy_log WHERE workspace_id=?1",
        )?;
        s.query_map(params![workspace], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<i64>>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (id, action, node, payload) in tidy {
        let payload: Value = serde_json::from_str(&payload).unwrap_or(Value::Null);
        let mut touched = Vec::new();
        touched_nodes(node, &payload, &mut touched);
        let drop_it = (!keep_merges && CHOICE_ACTIONS.contains(&action.as_str()))
            || touched.iter().any(|t| doomed_set.contains(t));
        if drop_it {
            tx.execute("DELETE FROM space_tidy_log WHERE id=?1", params![id])?;
        }
    }
    for id in &doomed {
        tx.execute(
            "DELETE FROM space_node_revisions WHERE node_id=?1",
            params![id],
        )?;
        tx.execute("DELETE FROM space_aliases WHERE node_id=?1", params![id])?;
        tx.execute("DELETE FROM space_path_rules WHERE node_id=?1", params![id])?;
        tx.execute(
            "DELETE FROM space_hint_dismissals WHERE a_id=?1 OR b_id=?1",
            params![id],
        )?;
    }
    // Children first is not needed: the references are all inside this set.
    tx.execute("PRAGMA defer_foreign_keys=ON", [])?;
    for id in &doomed {
        tx.execute("DELETE FROM space_nodes WHERE id=?1", params![id])?;
    }

    // c. Fresh start: written pages go to Recently removed, text intact.
    let mut written_hidden = 0;
    if !keep_written {
        let roots = {
            let mut s = tx.prepare(
                "SELECT id FROM space_nodes WHERE workspace_id=?1 AND archived_at IS NULL
                 AND origin!='agent' AND kind!='group' ORDER BY id",
            )?;
            s.query_map(params![workspace], |r| r.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        for id in roots {
            let live: bool = tx.query_row(
                "SELECT archived_at IS NULL FROM space_nodes WHERE id=?1",
                params![id],
                |r| r.get(0),
            )?;
            if live {
                remove_node_in(&tx, workspace, id, false)?;
                written_hidden += 1;
            }
        }
    }

    // d. Reset the backfill state so a crash mid-regrowth replays from the start.
    tx.execute(
        "DELETE FROM space_backfill_state WHERE workspace_id=?1",
        params![workspace],
    )?;
    tx.commit()?;
    drop(conn);

    // e. Regrow agent pages from every event in short batches.
    let pages_created = replay_events(store, workspace, None)?;
    store.connect()?.execute(
        "INSERT INTO space_backfill_state(workspace_id, done_at, version) VALUES(?1,?2,?3)
         ON CONFLICT(workspace_id) DO UPDATE SET done_at=excluded.done_at, version=excluded.version",
        params![workspace, now(), BACKFILL_VERSION],
    )?;
    Ok(StartOverResult {
        snapshot_id,
        counts,
        pages_created,
        written_hidden,
    })
}

fn info(r: &rusqlite::Row) -> rusqlite::Result<SnapshotInfo> {
    Ok(SnapshotInfo {
        id: r.get(0)?,
        created_at: r.get(1)?,
        expires_at: r.get(2)?,
        pages_rebuilt: r.get(3)?,
        written_pages: r.get(4)?,
        events: r.get(5)?,
    })
}

/// The newest snapshot that has not expired. Expired ones are purged here.
pub fn latest_snapshot(store: &Store, workspace: &str) -> Result<Option<SnapshotInfo>> {
    let conn = store.connect()?;
    purge_expired(&conn)?;
    Ok(conn
        .query_row(
            "SELECT id,created_at,expires_at,pages_rebuilt,written_pages,events
             FROM space_snapshots WHERE workspace_id=?1 AND expires_at>?2
             ORDER BY id DESC LIMIT 1",
            params![workspace, now()],
            info,
        )
        .optional()?)
}

/// Text the owner wrote after the snapshot is never lost by a restore: newer
/// bodies win (the snapshot's text stays in History), and pages created or
/// written since come back under their parent, or at the top level.
fn keep_newer_text(
    tx: &Connection,
    workspace: &str,
    data: &Value,
    taken_at: &str,
    current: &[Value],
    current_revs: &[Value],
) -> Result<()> {
    let old: BTreeMap<i64, &Value> = data["space_nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|n| Some((n["id"].as_i64()?, n)))
        .collect();
    let snap_revs: BTreeSet<i64> = data["space_node_revisions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| r["id"].as_i64())
        .collect();
    let is_new_rev = |r: &&Value| !r["id"].as_i64().is_some_and(|i| snap_revs.contains(&i));
    let has_body = |n: &Value| n["body_md"].as_str().is_some_and(|b| !b.trim().is_empty());
    let mut present: BTreeSet<i64> = old.keys().copied().collect();
    let mut extra: Vec<&Value> = Vec::new();
    for n in current {
        let Some(id) = n["id"].as_i64() else { continue };
        match old.get(&id) {
            Some(o) => {
                let newer = n["body_md"] != o["body_md"]
                    && n["body_updated_at"].as_str().unwrap_or("") > taken_at;
                if !newer {
                    continue;
                }
                if has_body(o) {
                    add_revision(tx, id, o["body_md"].as_str().unwrap_or(""), "restore")?;
                }
                tx.execute(
                    "UPDATE space_nodes SET body_md=?1, body_updated_at=?2, origin=?3 WHERE id=?4",
                    params![
                        n["body_md"].as_str(),
                        n["body_updated_at"].as_str(),
                        n["origin"].as_str().unwrap_or("written"),
                        id
                    ],
                )?;
                for r in current_revs
                    .iter()
                    .filter(|r| r["node_id"] == n["id"])
                    .filter(is_new_rev)
                {
                    add_revision(
                        tx,
                        id,
                        r["body_md"].as_str().unwrap_or(""),
                        r["reason"].as_str().unwrap_or("edit"),
                    )?;
                }
            }
            None => {
                if n["origin"].as_str() != Some("agent") || has_body(n) {
                    present.insert(id);
                    extra.push(n);
                }
            }
        }
    }
    for n in extra {
        let mut row = n.clone();
        let parent = n["parent_id"].as_i64().filter(|p| present.contains(p));
        row["parent_id"] = json!(parent);
        if n["archived_at"].is_null() {
            let base = n["name"].as_str().unwrap_or("Page").to_string();
            let mut name = base.clone();
            let mut k = 1;
            while tx.query_row(
                "SELECT COUNT(*) FROM space_nodes WHERE workspace_id=?1
                   AND COALESCE(parent_id,0)=COALESCE(?2,0) AND name_norm=?3 AND archived_at IS NULL",
                params![workspace, parent, normalize(&name)],
                |r| r.get::<_, i64>(0),
            )? > 0
            {
                k += 1;
                name = format!("{base} (kept {k})");
            }
            row["name"] = json!(name);
            row["name_norm"] = json!(normalize(&name));
        }
        insert_row(tx, "space_nodes", &row)?;
        let id = n["id"].as_i64().unwrap_or(0);
        for r in current_revs
            .iter()
            .filter(|r| r["node_id"].as_i64() == Some(id))
            .filter(is_new_rev)
        {
            add_revision(
                tx,
                id,
                r["body_md"].as_str().unwrap_or(""),
                r["reason"].as_str().unwrap_or("edit"),
            )?;
        }
    }
    Ok(())
}

fn insert_row(tx: &Connection, table: &str, row: &Value) -> Result<()> {
    let Some(obj) = row.as_object() else {
        return Ok(());
    };
    let cols: Vec<&String> = obj.keys().collect();
    let sql = format!(
        "INSERT INTO {table}({}) VALUES({})",
        cols.iter()
            .map(|c| c.as_str())
            .collect::<Vec<_>>()
            .join(","),
        (1..=cols.len())
            .map(|i| format!("?{i}"))
            .collect::<Vec<_>>()
            .join(",")
    );
    let vals: Vec<rusqlite::types::Value> = obj
        .values()
        .map(|v| match v {
            Value::Null => rusqlite::types::Value::Null,
            Value::Number(n) if n.is_i64() => rusqlite::types::Value::Integer(n.as_i64().unwrap()),
            Value::Number(n) => rusqlite::types::Value::Real(n.as_f64().unwrap_or(0.0)),
            Value::String(s) => rusqlite::types::Value::Text(s.clone()),
            other => rusqlite::types::Value::Text(other.to_string()),
        })
        .collect();
    tx.execute(&sql, rusqlite::params_from_iter(vals))?;
    Ok(())
}

/// Put Space back exactly as it was when the snapshot was taken.
pub fn restore_snapshot(store: &Store, workspace: &str, id: i64) -> Result<()> {
    let _guard = REBUILD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut conn = store.connect()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    purge_expired(&tx)?;
    let data: Option<(String, String)> = tx
        .query_row(
            "SELECT data_json,created_at FROM space_snapshots WHERE id=?1 AND workspace_id=?2",
            params![id, workspace],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((data, taken_at)) = data else {
        return conflict("This copy of Space is no longer kept (24 hours have passed).");
    };
    let data: Value = serde_json::from_str(&data)?;
    // What the owner has now, read before anything is replaced.
    let current_nodes = dump(&tx, "space_nodes", "workspace_id=?1", workspace)?;
    let current_revs = dump(
        &tx,
        "space_node_revisions",
        "node_id IN (SELECT id FROM space_nodes WHERE workspace_id=?1)",
        workspace,
    )?;
    tx.execute("PRAGMA defer_foreign_keys=ON", [])?;
    for (table, filter) in TABLES.iter().rev() {
        tx.execute(
            &format!("DELETE FROM {table} WHERE {filter}"),
            params![workspace],
        )?;
    }
    for (table, _) in TABLES {
        for row in data[table].as_array().into_iter().flatten() {
            insert_row(&tx, table, row)?;
        }
    }
    keep_newer_text(
        &tx,
        workspace,
        &data,
        &taken_at,
        &current_nodes,
        &current_revs,
    )?;
    tx.execute("DELETE FROM space_snapshots WHERE id=?1", params![id])?;
    tx.commit()?;
    drop(conn);
    // The current backfill state is kept. Pages for events ingested since the
    // snapshot grow back now.
    replay_events(store, workspace, Some(&taken_at))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn setup() -> (Store, String) {
        let path =
            std::env::temp_dir().join(format!("log-inbox-rebuild-{}.sqlite3", Uuid::new_v4()));
        let store = Store::open(path).expect("store opens");
        let p = store
            .create_pending_workspace_profile(
                "space",
                "UTC",
                "Daily",
                "{date}.md",
                None,
                "markdown",
            )
            .unwrap();
        store.activate_workspace_profile(&p.id).unwrap();
        (store, p.id)
    }

    fn ev(store: &Store, meta: Value) {
        store
            .insert_event(crate::models::LogEventInput {
                source: "codex/test".into(),
                level: None,
                timestamp: None,
                message: "Did a thing".into(),
                metadata: meta.as_object().cloned(),
                fingerprint: None,
            })
            .unwrap();
    }

    /// Agent pages "Forms/Builder" and "Typo Forms", a written page with text,
    /// and an alias from a merge.
    fn seeded() -> (Store, String, i64) {
        let (store, ws) = setup();
        ev(&store, json!({"product":"Forms","feature":"Builder"}));
        ev(&store, json!({"product":"Typo Forms"}));
        let snap = snapshot(&store, &ws).unwrap();
        let by = |n: &str| snap.nodes.iter().find(|x| x.name_norm == n).unwrap().id;
        merge(&store, &ws, by("typo forms"), by("forms")).unwrap();
        let (note, _, _) = create_note(&store, &ws, None, "My notes").unwrap();
        let conn = store.connect().unwrap();
        conn.execute(
            "UPDATE space_nodes SET body_md='hello text', body_updated_at='t' WHERE id=?1",
            params![note],
        )
        .unwrap();
        (store, ws, note)
    }

    fn state(store: &Store, ws: &str) -> Value {
        let conn = store.connect().unwrap();
        let mut o = serde_json::Map::new();
        for (t, f) in TABLES {
            o.insert(t.into(), Value::Array(dump(&conn, t, f, ws).unwrap()));
        }
        Value::Object(o)
    }

    #[test]
    fn keep_both_preserves_written_text_and_aliases() {
        let (store, ws, note) = seeded();
        let before = start_over_preview(&store, &ws, true, true).unwrap();
        assert_eq!(before.written_pages, 1);
        assert!(before.merges >= 1);
        let res = start_over(&store, &ws, true, true).unwrap();
        assert_eq!(res.written_hidden, 0);
        let conn = store.connect().unwrap();
        let body: String = conn
            .query_row(
                "SELECT body_md FROM space_nodes WHERE id=?1",
                params![note],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(body, "hello text");
        let snap = snapshot(&store, &ws).unwrap();
        assert!(snap.nodes.iter().any(|n| n.id == note));
        assert!(!snap.aliases.is_empty());
        // The old name still resolves through the kept alias, so it does not regrow.
        assert!(!snap.nodes.iter().any(|n| n.name_norm == "typo forms"));
    }

    #[test]
    fn fresh_start_hides_written_pages_but_keeps_their_body() {
        let (store, ws, note) = seeded();
        let res = start_over(&store, &ws, false, false).unwrap();
        assert_eq!(res.written_hidden, 1);
        let snap = snapshot(&store, &ws).unwrap();
        assert!(!snap.nodes.iter().any(|n| n.id == note));
        assert!(snap.aliases.is_empty());
        let removed = list_removed(&store, &ws).unwrap();
        assert!(removed.iter().any(|r| r.node_id == note && r.has_text));
        let conn = store.connect().unwrap();
        let body: String = conn
            .query_row(
                "SELECT body_md FROM space_nodes WHERE id=?1",
                params![note],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(body, "hello text");
        // And it can be brought back.
        undo(
            &store,
            removed.iter().find(|r| r.node_id == note).unwrap().tidy_id,
        )
        .unwrap();
        assert!(
            snapshot(&store, &ws)
                .unwrap()
                .nodes
                .iter()
                .any(|n| n.id == note)
        );
    }

    #[test]
    fn agent_pages_regrow_from_events() {
        let (store, ws, _) = seeded();
        let res = start_over(&store, &ws, true, false).unwrap();
        assert!(res.counts.pages_to_rebuild >= 2);
        assert!(res.pages_created >= 3);
        let snap = snapshot(&store, &ws).unwrap();
        for name in ["forms", "builder", "typo forms"] {
            assert!(snap.nodes.iter().any(|n| n.name_norm == name), "{name}");
        }
        assert!(
            snap.nodes
                .iter()
                .filter(|n| n.name_norm == "forms")
                .all(|n| n.origin == "agent")
        );
    }

    #[test]
    fn restore_gives_back_the_exact_state() {
        let (store, ws, _) = seeded();
        let before = state(&store, &ws);
        let backfill_before = snapshot(&store, &ws).unwrap().nodes.len();
        let res = start_over(&store, &ws, false, false).unwrap();
        assert_ne!(state(&store, &ws), before);
        let latest = latest_snapshot(&store, &ws).unwrap().unwrap();
        assert_eq!(latest.id, res.snapshot_id);
        restore_snapshot(&store, &ws, res.snapshot_id).unwrap();
        assert_eq!(state(&store, &ws), before);
        assert_eq!(snapshot(&store, &ws).unwrap().nodes.len(), backfill_before);
        assert!(latest_snapshot(&store, &ws).unwrap().is_none());
    }

    #[test]
    fn snapshots_expire_and_are_purged() {
        let (store, ws, _) = seeded();
        let res = start_over(&store, &ws, true, true).unwrap();
        store
            .connect()
            .unwrap()
            .execute(
                "UPDATE space_snapshots SET expires_at='2000-01-01T00:00:00+00:00'",
                [],
            )
            .unwrap();
        assert!(latest_snapshot(&store, &ws).unwrap().is_none());
        let n: i64 = store
            .connect()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM space_snapshots", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0);
        assert!(restore_snapshot(&store, &ws, res.snapshot_id).is_err());
    }

    fn set_body(store: &Store, id: i64, body: &str, at: &str) {
        store
            .connect()
            .unwrap()
            .execute(
                "UPDATE space_nodes SET body_md=?1, body_updated_at=?2, origin='written' WHERE id=?3",
                params![body, at, id],
            )
            .unwrap();
    }

    #[test]
    fn restore_keeps_text_written_since_and_the_old_text_in_history() {
        let (store, ws, note) = seeded();
        let res = start_over(&store, &ws, true, true).unwrap();
        set_body(&store, note, "newer text", "2999-01-01T00:00:00+00:00");
        restore_snapshot(&store, &ws, res.snapshot_id).unwrap();
        let conn = store.connect().unwrap();
        let body: String = conn
            .query_row(
                "SELECT body_md FROM space_nodes WHERE id=?1",
                params![note],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(body, "newer text");
        let kept: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM space_node_revisions WHERE node_id=?1 AND body_md='hello text'",
                params![note],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(kept, 1);
    }

    #[test]
    fn restore_does_not_duplicate_revisions() {
        let (store, ws, note) = seeded();
        add_revision(&store.connect().unwrap(), note, "older text", "edit").unwrap();
        let res = start_over(&store, &ws, true, true).unwrap();
        set_body(&store, note, "newer text", "2999-01-01T00:00:00+00:00");
        restore_snapshot(&store, &ws, res.snapshot_id).unwrap();
        let n: i64 = store
            .connect()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM space_node_revisions WHERE node_id=?1 AND body_md='older text'",
                params![note],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn restore_keeps_backfill_state_and_grows_pages_for_newer_events() {
        let (store, ws, _) = seeded();
        let res = start_over(&store, &ws, true, true).unwrap();
        ev(&store, json!({"product":"Later Product"}));
        restore_snapshot(&store, &ws, res.snapshot_id).unwrap();
        let snap = snapshot(&store, &ws).unwrap();
        assert!(snap.nodes.iter().any(|n| n.name_norm == "later product"));
        let v: i64 = store
            .connect()
            .unwrap()
            .query_row(
                "SELECT version FROM space_backfill_state WHERE workspace_id=?1",
                params![ws],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(v, BACKFILL_VERSION);
    }

    #[test]
    fn restore_reattaches_pages_written_since() {
        let (store, ws, note) = seeded();
        let res = start_over(&store, &ws, true, true).unwrap();
        let (under, _, _) = create_note(&store, &ws, Some(note), "Child").unwrap();
        set_body(&store, under, "child text", "2999-01-01T00:00:00+00:00");
        // A page under an agent page that the restore will not bring back.
        ev(&store, json!({"product":"Brand New"}));
        let snap = snapshot(&store, &ws).unwrap();
        let bn = snap
            .nodes
            .iter()
            .find(|n| n.name_norm == "brand new")
            .unwrap()
            .id;
        let (orphan, _, _) = create_note(&store, &ws, Some(bn), "Orphan").unwrap();
        set_body(&store, orphan, "orphan text", "2999-01-01T00:00:00+00:00");
        restore_snapshot(&store, &ws, res.snapshot_id).unwrap();
        let snap = snapshot(&store, &ws).unwrap();
        let child = snap.nodes.iter().find(|n| n.id == under).unwrap();
        assert_eq!(child.parent_id, Some(note));
        let orphan = snap.nodes.iter().find(|n| n.id == orphan).unwrap();
        assert_eq!(orphan.parent_id, None);
        assert!(orphan.has_body);
        // The event came after the snapshot, so its page grows back (new id).
        assert!(snap.nodes.iter().any(|n| n.name_norm == "brand new"));
    }
}
