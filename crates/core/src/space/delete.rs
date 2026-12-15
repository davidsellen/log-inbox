//! "Delete for good": remove a page and the agent reports that resolve to it.
//! The owner's own content is never deleted: manual events and written text stay.

use super::*;
use std::collections::BTreeSet;

/// What "Delete for good" would remove, for the confirm step.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeleteCounts {
    /// Agent reports (events) deleted.
    pub reports: usize,
    /// Pages deleted from the database.
    pub pages: usize,
    /// Pages kept (hidden) because they, or a page below, have written text.
    pub kept_pages: usize,
}

struct Plan {
    delete_nodes: Vec<i64>,
    keep_nodes: Vec<i64>,
    event_ids: Vec<String>,
}

fn plan(tx: &Connection, workspace: &str, node_id: i64) -> Result<Plan> {
    let (_, _, kind) = node_row(tx, workspace, node_id)?;
    ensure_live(tx, node_id)?;
    if kind == "group" {
        return conflict("A folder of notes cannot be deleted.");
    }
    let snapshot = load_snapshot(tx, workspace)?;
    let all = subtree(&snapshot, node_id);
    // Keep any page with written text, and every page above it inside the subtree.
    let mut keep: BTreeSet<i64> = BTreeSet::new();
    for id in &all {
        if !body_of(tx, *id)?.trim().is_empty() {
            let mut cur = *id;
            loop {
                keep.insert(cur);
                match snapshot.node(cur).and_then(|n| n.parent_id) {
                    Some(up) if cur != node_id => cur = up,
                    _ => break,
                }
            }
        }
    }
    let mut event_ids = Vec::new();
    let mut stmt = tx.prepare("SELECT id,metadata_json FROM log_events WHERE source<>?1")?;
    let rows = stmt
        .query_map(params![crate::manual_entry::MANUAL_SOURCE], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, raw) in rows {
        let Ok(meta) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let resolved = resolve(&meta, &snapshot);
        if let Some(at) = resolved.feature_id.or(resolved.product_id)
            && all.contains(&at)
        {
            event_ids.push(id);
        }
    }
    Ok(Plan {
        delete_nodes: all.iter().copied().filter(|i| !keep.contains(i)).collect(),
        keep_nodes: all.iter().copied().filter(|i| keep.contains(i)).collect(),
        event_ids,
    })
}

fn counts_of(p: &Plan) -> DeleteCounts {
    DeleteCounts {
        reports: p.event_ids.len(),
        pages: p.delete_nodes.len(),
        kept_pages: p.keep_nodes.len(),
    }
}

/// The counts the confirm step shows. Changes nothing.
pub fn delete_for_good_preview(
    store: &Store,
    workspace: &str,
    node_id: i64,
) -> Result<DeleteCounts> {
    let conn = store.connect()?;
    Ok(counts_of(&plan(&conn, workspace, node_id)?))
}

/// Permanently delete the page, its pages without text, and every agent report
/// that resolves to them. No undo. Returns the counts and the tidy id.
pub fn delete_for_good(
    store: &Store,
    workspace: &str,
    node_id: i64,
) -> Result<(DeleteCounts, i64)> {
    let _guard = REBUILD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut conn = store.connect()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let p = plan(&tx, workspace, node_id)?;
    let counts = counts_of(&p);
    let (name, parent, _) = node_row(&tx, workspace, node_id)?;

    for id in &p.event_ids {
        tx.execute("DELETE FROM log_events WHERE id=?1", params![id])?;
    }

    // Tidy history that touched a page going away can no longer be undone.
    let gone: BTreeSet<i64> = p.delete_nodes.iter().copied().collect();
    let tidy = {
        let mut s =
            tx.prepare("SELECT id,node_id,payload_json FROM space_tidy_log WHERE workspace_id=?1")?;
        s.query_map(params![workspace], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<i64>>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (id, node, payload) in tidy {
        let payload: Value = serde_json::from_str(&payload).unwrap_or(Value::Null);
        let mut touched = Vec::new();
        touched_nodes(node, &payload, &mut touched);
        if touched.iter().any(|t| gone.contains(t)) {
            tx.execute("DELETE FROM space_tidy_log WHERE id=?1", params![id])?;
        }
    }
    tx.execute("PRAGMA defer_foreign_keys=ON", [])?;
    for id in &p.delete_nodes {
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
        tx.execute("DELETE FROM space_ignored WHERE parent_id=?1", params![id])?;
    }
    for id in &p.delete_nodes {
        tx.execute("DELETE FROM space_nodes WHERE id=?1", params![id])?;
    }

    if p.keep_nodes.contains(&node_id) {
        // Written text stays: hide the page and its kept pages (Recently
        // removed), and ignore the name like "Ignore from agents".
        remove_node_in(&tx, workspace, node_id, true)?;
    } else {
        tx.execute(
            "INSERT OR IGNORE INTO space_ignored(workspace_id,parent_id,raw_value_norm,created_at)
             VALUES(?1,?2,?3,?4)",
            params![workspace, parent, normalize(&name), now()],
        )?;
    }
    let tidy_id = log_tidy(
        &tx,
        workspace,
        "delete",
        None,
        &json!({
            "reports": counts.reports, "pages": counts.pages, "kept_pages": counts.kept_pages,
        }),
    )?;
    tx.commit()?;
    Ok((counts, tidy_id))
}
