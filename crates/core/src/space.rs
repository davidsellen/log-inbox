//! Space: a workspace-level tree of products and features that raw event
//! metadata is resolved against at read time. Events are never rewritten.

use anyhow::{Context, Result};
use chrono::{DateTime, Duration, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::store::Store;

/// A node is flagged `new` for this many days after creation.
pub const NEW_NODE_DAYS: i64 = 7;

/// Lowercase, collapse whitespace, trim.
pub fn normalize(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub id: i64,
    pub parent_id: Option<i64>,
    pub kind: String,
    pub name: String,
    pub name_norm: String,
    pub created_at: String,
    pub is_new: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alias {
    pub id: i64,
    pub node_id: i64,
    pub raw_field: String,
    pub raw_value_norm: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathRule {
    pub id: i64,
    pub node_id: i64,
    pub repo: String,
    pub path_prefix: String,
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub nodes: Vec<Node>,
    pub aliases: Vec<Alias>,
    pub path_rules: Vec<PathRule>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    Exact,
    Alias,
    Path,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub product_id: Option<i64>,
    pub feature_id: Option<i64>,
    pub via: Via,
}

fn meta_str(meta: &Value, key: &str) -> Option<String> {
    let v = meta.get(key)?.as_str()?;
    let n = normalize(v);
    (!n.is_empty()).then_some(n)
}

fn raw_display(meta: &Value, key: &str) -> Option<String> {
    let v = meta.get(key)?.as_str()?;
    let d = v.split_whitespace().collect::<Vec<_>>().join(" ");
    (!d.is_empty()).then_some(d)
}

/// `feature`, falling back to the legacy `module` field.
fn feature_key(meta: &Value) -> &'static str {
    if meta_str(meta, "feature").is_some() {
        "feature"
    } else {
        "module"
    }
}

fn norm_path(p: &str) -> String {
    normalize(&p.replace('\\', "/"))
        .trim_matches('/')
        .to_string()
}

fn path_matches(path: &str, prefix: &str) -> bool {
    prefix.is_empty()
        || path == prefix
        || path
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('/'))
}

impl Snapshot {
    fn node(&self, id: i64) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }

    fn by_name(&self, kind: &str, parent: Option<Option<i64>>, norm: &str) -> Option<&Node> {
        self.nodes.iter().find(|n| {
            n.kind == kind && n.name_norm == norm && parent.is_none_or(|p| n.parent_id == p)
        })
    }

    fn by_alias(&self, kind: &str, field: &str, norm: &str) -> Option<&Node> {
        self.aliases
            .iter()
            .filter(|a| a.raw_field == field && a.raw_value_norm == norm)
            .filter_map(|a| self.node(a.node_id))
            .find(|n| n.kind == kind)
    }
}

/// Resolve event metadata against the snapshot. First match wins:
/// exact normalized name, alias, longest path prefix for the repo, Other.
pub fn resolve(event_meta: &Value, snapshot: &Snapshot) -> Resolved {
    let mut product_id = None;
    let mut feature_id = None;
    let mut via = Via::Other;
    let bump = |v: Via, via: &mut Via| {
        let rank = |v: Via| match v {
            Via::Exact => 3,
            Via::Alias => 2,
            Via::Path => 1,
            Via::Other => 0,
        };
        // Report the weakest mechanism needed (Exact > Alias > Path).
        if *via == Via::Other || rank(v) < rank(*via) {
            *via = v;
        }
    };

    if let Some(raw) = meta_str(event_meta, "product") {
        if let Some(n) = snapshot.by_name("product", Some(None), &raw) {
            product_id = Some(n.id);
            bump(Via::Exact, &mut via);
        } else if let Some(n) = snapshot.by_alias("product", "product", &raw) {
            product_id = Some(n.id);
            bump(Via::Alias, &mut via);
        }
    }

    let fkey = feature_key(event_meta);
    if let Some(raw) = meta_str(event_meta, fkey) {
        let scope = product_id.map(Some);
        if let Some(n) = snapshot.by_name("feature", scope, &raw) {
            feature_id = Some(n.id);
            bump(Via::Exact, &mut via);
        } else if let Some(n) = snapshot
            .aliases
            .iter()
            .filter(|a| a.raw_field == "feature" && a.raw_value_norm == raw)
            .filter_map(|a| snapshot.node(a.node_id))
            .find(|n| n.kind == "feature" && product_id.is_none_or(|p| n.parent_id == Some(p)))
        {
            feature_id = Some(n.id);
            bump(Via::Alias, &mut via);
        }
        if let (Some(f), None) = (feature_id, product_id) {
            product_id = snapshot.node(f).and_then(|n| n.parent_id);
        }
    }

    if (product_id.is_none() || feature_id.is_none())
        && let Some(node) = path_node(event_meta, snapshot)
    {
        {
            let (p, f) = if node.kind == "feature" {
                (node.parent_id, Some(node.id))
            } else {
                (Some(node.id), None)
            };
            let compatible = product_id.is_none_or(|have| p == Some(have));
            if compatible {
                let mut used = false;
                if product_id.is_none() && p.is_some() {
                    product_id = p;
                    used = true;
                }
                if feature_id.is_none() && f.is_some() {
                    feature_id = f;
                    used = true;
                }
                if used {
                    bump(Via::Path, &mut via);
                }
            }
        }
    }

    if product_id.is_none() && feature_id.is_none() {
        via = Via::Other;
    }
    Resolved {
        product_id,
        feature_id,
        via,
    }
}

fn path_node<'a>(meta: &Value, snapshot: &'a Snapshot) -> Option<&'a Node> {
    let repo = meta_str(meta, "repo")?;
    let paths: Vec<String> = meta
        .get("paths")?
        .as_array()?
        .iter()
        .filter_map(|p| p.as_str())
        .map(norm_path)
        .collect();
    snapshot
        .path_rules
        .iter()
        .filter(|r| normalize(&r.repo) == repo)
        .filter_map(|r| {
            let prefix = norm_path(&r.path_prefix);
            paths
                .iter()
                .any(|p| path_matches(p, &prefix))
                .then_some((prefix.len(), r))
        })
        .max_by_key(|(len, r)| (*len, r.id))
        .and_then(|(_, r)| snapshot.node(r.node_id))
}

fn is_new(created_at: &str) -> bool {
    DateTime::parse_from_rfc3339(created_at)
        .map(|t| Utc::now() - t.with_timezone(&Utc) < Duration::days(NEW_NODE_DAYS))
        .unwrap_or(false)
}

/// Load the active nodes, aliases and path rules of a workspace.
pub fn snapshot(store: &Store, workspace: &str) -> Result<Snapshot> {
    load_snapshot(&store.connect()?, workspace)
}

fn load_snapshot(conn: &Connection, workspace: &str) -> Result<Snapshot> {
    let mut nodes_stmt = conn.prepare(
        "SELECT id,parent_id,kind,name,name_norm,created_at FROM space_nodes
         WHERE workspace_id=?1 AND archived_at IS NULL ORDER BY id",
    )?;
    let nodes = nodes_stmt
        .query_map(params![workspace], |r| {
            let created_at: String = r.get(5)?;
            Ok(Node {
                id: r.get(0)?,
                parent_id: r.get(1)?,
                kind: r.get(2)?,
                name: r.get(3)?,
                name_norm: r.get(4)?,
                is_new: is_new(&created_at),
                created_at,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut alias_stmt = conn.prepare(
        "SELECT id,node_id,raw_field,raw_value_norm FROM space_aliases
         WHERE workspace_id=?1 AND removed_at IS NULL ORDER BY id",
    )?;
    let aliases = alias_stmt
        .query_map(params![workspace], |r| {
            Ok(Alias {
                id: r.get(0)?,
                node_id: r.get(1)?,
                raw_field: r.get(2)?,
                raw_value_norm: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut rule_stmt = conn.prepare(
        "SELECT id,node_id,repo,path_prefix FROM space_path_rules
         WHERE workspace_id=?1 AND removed_at IS NULL ORDER BY id",
    )?;
    let path_rules = rule_stmt
        .query_map(params![workspace], |r| {
            Ok(PathRule {
                id: r.get(0)?,
                node_id: r.get(1)?,
                repo: r.get(2)?,
                path_prefix: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Snapshot {
        nodes,
        aliases,
        path_rules,
    })
}

fn now() -> String {
    Utc::now().to_rfc3339()
}

fn insert_node(
    conn: &Connection,
    workspace: &str,
    parent: Option<i64>,
    kind: &str,
    name: &str,
) -> Result<i64> {
    conn.execute(
        "INSERT INTO space_nodes(workspace_id,parent_id,kind,name,name_norm,created_at)
         VALUES(?1,?2,?3,?4,?5,?6)",
        params![workspace, parent, kind, name, normalize(name), now()],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Create product and feature nodes for raw values that resolve to nothing
/// yet. Idempotent. Returns the ids of nodes created by this call.
pub fn ensure_nodes(store: &Store, workspace: &str, event_meta: &Value) -> Result<Vec<i64>> {
    let mut conn = store.connect()?;
    let tx = conn.transaction()?;
    let mut created = Vec::new();
    let snap = load_snapshot(&tx, workspace)?;

    let mut product_id = None;
    if let Some(raw) = meta_str(event_meta, "product") {
        let existing = snap
            .by_name("product", Some(None), &raw)
            .or_else(|| snap.by_alias("product", "product", &raw))
            .map(|n| n.id);
        product_id = match existing {
            Some(id) => Some(id),
            None => {
                let name = raw_display(event_meta, "product").unwrap_or(raw);
                let id = insert_node(&tx, workspace, None, "product", &name)?;
                created.push(id);
                Some(id)
            }
        };
    }
    let fkey = feature_key(event_meta);
    if let Some(raw) = meta_str(event_meta, fkey) {
        let existing = snap
            .by_name("feature", Some(product_id), &raw)
            .map(|n| n.id)
            .or_else(|| {
                snap.aliases
                    .iter()
                    .filter(|a| a.raw_field == "feature" && a.raw_value_norm == raw)
                    .filter_map(|a| snap.node(a.node_id))
                    .find(|n| n.kind == "feature" && n.parent_id == product_id)
                    .map(|n| n.id)
            });
        if existing.is_none() {
            let name = raw_display(event_meta, fkey).unwrap_or(raw);
            created.push(insert_node(&tx, workspace, product_id, "feature", &name)?);
        }
    }
    tx.commit()?;
    Ok(created)
}

fn log_tidy(
    conn: &Connection,
    workspace: &str,
    action: &str,
    node_id: Option<i64>,
    payload: &Value,
) -> Result<i64> {
    conn.execute(
        "INSERT INTO space_tidy_log(workspace_id,action,node_id,payload_json,created_at)
         VALUES(?1,?2,?3,?4,?5)",
        params![workspace, action, node_id, payload.to_string(), now()],
    )?;
    Ok(conn.last_insert_rowid())
}

fn node_row(conn: &Connection, workspace: &str, id: i64) -> Result<(String, Option<i64>, String)> {
    conn.query_row(
        "SELECT name,parent_id,kind FROM space_nodes WHERE id=?1 AND workspace_id=?2",
        params![id, workspace],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .optional()?
    .with_context(|| format!("space node {id} not found"))
}

fn ids(v: &Value, key: &str) -> Vec<i64> {
    v[key]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_i64).collect())
        .unwrap_or_default()
}

/// Rename a node. Returns the tidy id.
pub fn rename(store: &Store, workspace: &str, node_id: i64, new_name: &str) -> Result<i64> {
    anyhow::ensure!(
        !normalize(new_name).is_empty(),
        "node name must not be empty"
    );
    let mut conn = store.connect()?;
    let tx = conn.transaction()?;
    let (old, _, _) = node_row(&tx, workspace, node_id)?;
    let display = new_name.split_whitespace().collect::<Vec<_>>().join(" ");
    tx.execute(
        "UPDATE space_nodes SET name=?1,name_norm=?2 WHERE id=?3",
        params![display, normalize(&display), node_id],
    )?;
    let id = log_tidy(
        &tx,
        workspace,
        "rename",
        Some(node_id),
        &json!({"old_name": old, "new_name": display}),
    )?;
    tx.commit()?;
    Ok(id)
}

/// Merge `source` into `target`: archive the source, alias its name to the
/// target and carry its children, aliases and path rules over.
pub fn merge(store: &Store, workspace: &str, source: i64, target: i64) -> Result<i64> {
    anyhow::ensure!(source != target, "cannot merge a node into itself");
    let mut conn = store.connect()?;
    let tx = conn.transaction()?;
    let (src_name, src_parent, src_kind) = node_row(&tx, workspace, source)?;
    let (_, _, tgt_kind) = node_row(&tx, workspace, target)?;
    anyhow::ensure!(
        src_kind == tgt_kind,
        "can only merge nodes of the same kind"
    );

    let column = |sql: &str, id: i64| -> Result<Vec<i64>> {
        let mut stmt = tx.prepare(sql)?;
        let rows = stmt
            .query_map(params![id], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        Ok(rows)
    };
    let children = column(
        "SELECT id FROM space_nodes WHERE parent_id=?1 AND archived_at IS NULL",
        source,
    )?;
    let aliases = column(
        "SELECT id FROM space_aliases WHERE node_id=?1 AND removed_at IS NULL",
        source,
    )?;
    let rules = column(
        "SELECT id FROM space_path_rules WHERE node_id=?1 AND removed_at IS NULL",
        source,
    )?;
    for c in &children {
        tx.execute(
            "UPDATE space_nodes SET parent_id=?1 WHERE id=?2",
            params![target, c],
        )?;
    }
    tx.execute(
        "UPDATE space_aliases SET node_id=?1 WHERE node_id=?2 AND removed_at IS NULL",
        params![target, source],
    )?;
    tx.execute(
        "UPDATE space_path_rules SET node_id=?1 WHERE node_id=?2 AND removed_at IS NULL",
        params![target, source],
    )?;
    tx.execute(
        "UPDATE space_nodes SET archived_at=?1 WHERE id=?2",
        params![now(), source],
    )?;
    tx.execute(
        "INSERT INTO space_aliases(workspace_id,node_id,raw_field,raw_value_norm,created_at)
         VALUES(?1,?2,?3,?4,?5)",
        params![workspace, target, src_kind, normalize(&src_name), now()],
    )?;
    let alias_id = tx.last_insert_rowid();
    let id = log_tidy(
        &tx,
        workspace,
        "merge",
        Some(source),
        &json!({
            "source_id": source, "target_id": target, "source_parent_id": src_parent,
            "alias_id": alias_id, "moved_children": children,
            "moved_aliases": aliases, "moved_rules": rules,
        }),
    )?;
    tx.commit()?;
    Ok(id)
}

/// Move a node under a new parent (or to the top level with `None`).
pub fn move_node(
    store: &Store,
    workspace: &str,
    node_id: i64,
    new_parent: Option<i64>,
) -> Result<i64> {
    let mut conn = store.connect()?;
    let tx = conn.transaction()?;
    let (_, old_parent, kind) = node_row(&tx, workspace, node_id)?;
    if let Some(p) = new_parent {
        anyhow::ensure!(p != node_id, "cannot move a node under itself");
        let (_, _, pkind) = node_row(&tx, workspace, p)?;
        anyhow::ensure!(
            pkind == "product" && kind == "feature",
            "only features can be moved, and only under a product"
        );
    }
    tx.execute(
        "UPDATE space_nodes SET parent_id=?1 WHERE id=?2",
        params![new_parent, node_id],
    )?;
    let id = log_tidy(
        &tx,
        workspace,
        "move",
        Some(node_id),
        &json!({"old_parent_id": old_parent, "new_parent_id": new_parent}),
    )?;
    tx.commit()?;
    Ok(id)
}

/// Learn that changes under `path_prefix` in `repo` belong to `node_id`.
pub fn learn_path(
    store: &Store,
    workspace: &str,
    node_id: i64,
    repo: &str,
    path_prefix: &str,
) -> Result<i64> {
    let mut conn = store.connect()?;
    let tx = conn.transaction()?;
    node_row(&tx, workspace, node_id)?;
    let prefix = norm_path(path_prefix);
    tx.execute(
        "INSERT INTO space_path_rules(workspace_id,node_id,repo,path_prefix,created_at)
         VALUES(?1,?2,?3,?4,?5)",
        params![workspace, node_id, repo.trim(), prefix, now()],
    )?;
    let rule_id = tx.last_insert_rowid();
    let id = log_tidy(
        &tx,
        workspace,
        "learn_path",
        Some(node_id),
        &json!({"rule_id": rule_id, "repo": repo.trim(), "path_prefix": prefix}),
    )?;
    tx.commit()?;
    Ok(id)
}

/// Undo a tidy action. Fails if it was already undone.
pub fn undo(store: &Store, tidy_id: i64) -> Result<()> {
    let mut conn = store.connect()?;
    let tx = conn.transaction()?;
    let (action, node_id, payload, undone): (String, Option<i64>, String, Option<String>) = tx
        .query_row(
            "SELECT action,node_id,payload_json,undone_at FROM space_tidy_log WHERE id=?1",
            params![tidy_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?
        .with_context(|| format!("tidy {tidy_id} not found"))?;
    anyhow::ensure!(undone.is_none(), "tidy {tidy_id} was already undone");
    let p: Value = serde_json::from_str(&payload)?;
    let ts = now();
    match action.as_str() {
        "rename" => {
            let old = p["old_name"].as_str().unwrap_or_default();
            tx.execute(
                "UPDATE space_nodes SET name=?1,name_norm=?2 WHERE id=?3",
                params![old, normalize(old), node_id],
            )?;
        }
        "merge" => {
            let source = p["source_id"].as_i64().context("source_id")?;
            let target = p["target_id"].as_i64().context("target_id")?;
            tx.execute(
                "UPDATE space_nodes SET archived_at=NULL WHERE id=?1",
                params![source],
            )?;
            tx.execute(
                "UPDATE space_aliases SET removed_at=?1 WHERE id=?2",
                params![ts, p["alias_id"].as_i64()],
            )?;
            for (key, table) in [
                ("moved_aliases", "space_aliases"),
                ("moved_rules", "space_path_rules"),
            ] {
                for id in ids(&p, key) {
                    tx.execute(
                        &format!("UPDATE {table} SET node_id=?1 WHERE id=?2"),
                        params![source, id],
                    )?;
                }
            }
            for id in ids(&p, "moved_children") {
                tx.execute(
                    "UPDATE space_nodes SET parent_id=?1 WHERE id=?2",
                    params![source, id],
                )?;
            }
            let _ = target;
        }
        "move" => {
            tx.execute(
                "UPDATE space_nodes SET parent_id=?1 WHERE id=?2",
                params![p["old_parent_id"].as_i64(), node_id],
            )?;
        }
        "learn_path" => {
            tx.execute(
                "UPDATE space_path_rules SET removed_at=?1 WHERE id=?2",
                params![ts, p["rule_id"].as_i64()],
            )?;
        }
        other => anyhow::bail!("unknown tidy action {other}"),
    }
    tx.execute(
        "UPDATE space_tidy_log SET undone_at=?1 WHERE id=?2",
        params![ts, tidy_id],
    )?;
    tx.commit()?;
    Ok(())
}

/// One entry of the tidy log, with a sentence an owner can read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TidyEntry {
    pub id: i64,
    pub action: String,
    pub node_id: Option<i64>,
    pub text: String,
    pub created_at: String,
    pub undone: bool,
}

fn any_node_name(conn: &Connection, id: Option<i64>) -> String {
    id.and_then(|id| {
        conn.query_row(
            "SELECT name FROM space_nodes WHERE id=?1",
            params![id],
            |r| r.get::<_, String>(0),
        )
        .ok()
    })
    .unwrap_or_else(|| "a removed item".to_owned())
}

/// The latest tidy actions, newest first. With `node_id`, only those that
/// touched that node (as source, target, new parent or subject).
pub fn list_tidy(
    store: &Store,
    workspace: &str,
    limit: usize,
    node_id: Option<i64>,
) -> Result<Vec<TidyEntry>> {
    let conn = store.connect()?;
    let mut stmt = conn.prepare(
        "SELECT id,action,node_id,payload_json,created_at,undone_at FROM space_tidy_log
         WHERE workspace_id=?1 ORDER BY id DESC",
    )?;
    let rows = stmt
        .query_map(params![workspace], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<i64>>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<String>>(5)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = Vec::new();
    for (id, action, subject, payload, created_at, undone) in rows {
        let p: Value = serde_json::from_str(&payload).unwrap_or(Value::Null);
        if let Some(wanted) = node_id {
            let touched = [
                subject,
                p["target_id"].as_i64(),
                p["new_parent_id"].as_i64(),
            ];
            if !touched.contains(&Some(wanted)) {
                continue;
            }
        }
        let name = any_node_name(&conn, subject);
        let text = match action.as_str() {
            "rename" => format!(
                "Renamed \"{}\" to {}",
                p["old_name"].as_str().unwrap_or_default(),
                p["new_name"].as_str().unwrap_or_default()
            ),
            "merge" => format!(
                "Merged \"{name}\" into {}",
                any_node_name(&conn, p["target_id"].as_i64())
            ),
            "move" => match p["new_parent_id"].as_i64() {
                Some(parent) => {
                    format!("Moved {name} under {}", any_node_name(&conn, Some(parent)))
                }
                None => format!("Moved {name} to the top level"),
            },
            "learn_path" => format!(
                "Learned that {}/{} belongs to {name}",
                p["repo"].as_str().unwrap_or_default(),
                p["path_prefix"].as_str().unwrap_or_default()
            ),
            other => other.to_owned(),
        };
        out.push(TidyEntry {
            id,
            action,
            node_id: subject,
            text,
            created_at,
            undone: undone.is_some(),
        });
        if out.len() >= limit {
            break;
        }
    }
    Ok(out)
}

/// First-run backfill: when the workspace has no nodes at all, create them
/// from the events of the last `days` days. Idempotent and safe to repeat.
pub fn backfill_if_empty(store: &Store, workspace: &str, days: i64) -> Result<usize> {
    let conn = store.connect()?;
    let existing: i64 = conn.query_row(
        "SELECT COUNT(*) FROM space_nodes WHERE workspace_id=?1",
        params![workspace],
        |r| r.get(0),
    )?;
    if existing > 0 {
        return Ok(0);
    }
    let since = (Utc::now() - Duration::days(days)).to_rfc3339();
    let mut stmt = conn.prepare(
        "SELECT metadata_json FROM log_events WHERE timestamp >= ?1 ORDER BY timestamp ASC",
    )?;
    let metas = stmt
        .query_map(params![since], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    drop(conn);
    let mut created = 0;
    for raw in metas {
        let Ok(meta) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        if ["product", "feature", "module"]
            .iter()
            .all(|k| meta_str(&meta, k).is_none())
        {
            continue;
        }
        created += ensure_nodes(store, workspace, &meta)?.len();
    }
    Ok(created)
}

fn squash(norm: &str) -> String {
    norm.chars().filter(|c| c.is_alphanumeric()).collect()
}

/// Pairs `(variant, target)` of same-kind siblings whose names look like the
/// same thing: equal after dropping spaces and punctuation, or one contains
/// the other (at least 4 characters). The newer node is the variant.
pub fn variant_hints(snapshot: &Snapshot) -> Vec<(i64, i64)> {
    let mut hints = Vec::new();
    for (i, a) in snapshot.nodes.iter().enumerate() {
        for b in &snapshot.nodes[i + 1..] {
            if a.kind != b.kind || a.parent_id != b.parent_id {
                continue;
            }
            let (sa, sb) = (squash(&a.name_norm), squash(&b.name_norm));
            let (short, long) = if sa.len() <= sb.len() {
                (&sa, &sb)
            } else {
                (&sb, &sa)
            };
            if sa == sb || (short.chars().count() >= 4 && long.contains(short.as_str())) {
                // `nodes` is ordered by id, so `b` is the newer one.
                hints.push((b.id, a.id));
            }
        }
    }
    hints
}

/// What one node (own events only) did in the window.
#[derive(Debug, Clone, Default)]
pub struct NodeStats {
    pub last_activity: Option<DateTime<Utc>>,
    pub outcomes: Vec<(DateTime<Utc>, String)>,
    pub repos: std::collections::BTreeSet<String>,
    pub spans: Vec<crate::time_report::Span>,
    pub day_spans: std::collections::BTreeMap<chrono::NaiveDate, Vec<crate::time_report::Span>>,
}

#[derive(Debug, Clone, Default)]
pub struct Activity {
    pub by_node: std::collections::BTreeMap<i64, NodeStats>,
}

/// Days of events read to find last activity, outcomes and repos.
pub const ACTIVITY_DAYS: i64 = 30;
/// Days that count towards "this week" minutes and the recent-days list.
pub const WEEK_DAYS: i64 = 7;

/// Resolve recent events against the snapshot. Minutes use the time report's
/// rule: gaps up to its idle limit between consecutive events of a session,
/// attributed to the later event's node.
pub fn activity(
    store: &Store,
    timezone: &str,
    snapshot: &Snapshot,
    now: DateTime<Utc>,
) -> Result<Activity> {
    use crate::time_report::{IDLE_GAP_MINUTES, is_lifecycle_signal};
    let tz: chrono_tz::Tz = timezone.parse().unwrap_or(chrono_tz::UTC);
    let week_start = now - Duration::days(WEEK_DAYS);
    // The store caps one query, so read it a day at a time.
    let mut events = Vec::new();
    let mut from = now - Duration::days(ACTIVITY_DAYS);
    let end = now + Duration::days(1);
    while from < end {
        let to = (from + Duration::days(1)).min(end);
        events.extend(store.get_events_between(from, to, 500)?.events);
        from = to;
    }
    let resolved_node = |meta: &serde_json::Map<String, Value>| {
        let r = resolve(&Value::Object(meta.clone()), snapshot);
        r.feature_id.or(r.product_id)
    };
    let text = |e: &crate::models::StoredLogEvent, k: &str| {
        e.metadata
            .get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
    };
    let mut out = Activity::default();
    let mut sessions: std::collections::BTreeMap<String, Vec<&crate::models::StoredLogEvent>> =
        Default::default();
    for e in &events {
        let node = resolved_node(&e.metadata);
        if let Some(id) = node {
            let stats = out.by_node.entry(id).or_default();
            stats.last_activity = stats.last_activity.max(Some(e.timestamp));
            if let Some(repo) = text(e, "repo") {
                stats.repos.insert(repo);
            }
            if !is_lifecycle_signal(e) {
                let sentence = crate::time_report::first_sentence(
                    &text(e, "outcome").unwrap_or_else(|| e.message.clone()),
                );
                if !sentence.is_empty() {
                    stats.outcomes.push((e.timestamp, sentence));
                }
            }
        }
        let session = text(e, "session_id")
            .or_else(|| text(e, "task_id"))
            .unwrap_or_else(|| format!("event:{}", e.id));
        sessions
            .entry(format!("{}\u{1f}{session}", e.source))
            .or_default()
            .push(e);
    }
    for list in sessions.values_mut() {
        list.sort_by_key(|e| e.timestamp);
        for pair in list.windows(2) {
            let (earlier, later) = (pair[0], pair[1]);
            let gap = later.timestamp - earlier.timestamp;
            if later.timestamp < week_start
                || gap <= Duration::zero()
                || gap > Duration::minutes(IDLE_GAP_MINUTES)
            {
                continue;
            }
            if let Some(id) = resolved_node(&later.metadata) {
                let stats = out.by_node.entry(id).or_default();
                let span = (earlier.timestamp, later.timestamp);
                stats.spans.push(span);
                let day = later.timestamp.with_timezone(&tz).date_naive();
                stats.day_spans.entry(day).or_default().push(span);
            }
        }
    }
    Ok(out)
}

/// Aggregated numbers for a node and (for a product) its features.
#[derive(Debug, Clone, Default)]
pub struct Rollup {
    pub minutes: i64,
    pub last_activity: Option<DateTime<Utc>>,
    pub outcomes: Vec<String>,
    pub repos: Vec<String>,
    pub days: Vec<(chrono::NaiveDate, i64)>,
}

impl Activity {
    /// Combine the stats of `ids`. Overlapping time counts once.
    pub fn rollup(&self, ids: &[i64]) -> Rollup {
        let mut spans = Vec::new();
        let mut day_spans: std::collections::BTreeMap<_, Vec<_>> = Default::default();
        let mut outcomes: Vec<(DateTime<Utc>, String)> = Vec::new();
        let mut repos = std::collections::BTreeSet::new();
        let mut last = None;
        for id in ids {
            let Some(s) = self.by_node.get(id) else {
                continue;
            };
            spans.extend(s.spans.iter().copied());
            for (d, v) in &s.day_spans {
                day_spans.entry(*d).or_default().extend(v.iter().copied());
            }
            outcomes.extend(s.outcomes.iter().cloned());
            repos.extend(s.repos.iter().cloned());
            last = last.max(s.last_activity);
        }
        outcomes.sort_by_key(|a| std::cmp::Reverse(a.0));
        let mut seen = std::collections::BTreeSet::new();
        let outcomes = outcomes
            .into_iter()
            .filter(|(_, t)| seen.insert(t.to_lowercase()))
            .take(6)
            .map(|(_, t)| t)
            .collect();
        let mut days: Vec<_> = day_spans
            .into_iter()
            .map(|(d, v)| (d, crate::time_report::merge_minutes(v)))
            .collect();
        days.sort_by_key(|a| std::cmp::Reverse(a.0));
        days.truncate(7);
        Rollup {
            minutes: crate::time_report::merge_minutes(spans),
            last_activity: last,
            outcomes,
            repos: repos.into_iter().collect(),
            days,
        }
    }
}

/// Ids of `id` and its active descendants.
pub fn subtree(snapshot: &Snapshot, id: i64) -> Vec<i64> {
    let mut ids = vec![id];
    ids.extend(
        snapshot
            .nodes
            .iter()
            .filter(|n| n.parent_id == Some(id))
            .map(|n| n.id),
    );
    ids
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn setup() -> (Store, String) {
        let path = std::env::temp_dir().join(format!("log-inbox-space-{}.sqlite3", Uuid::new_v4()));
        let store = Store::open(path).expect("store opens");
        let profile = store
            .create_pending_workspace_profile(
                "space",
                "UTC",
                "Daily",
                "{date}.md",
                None,
                "markdown",
            )
            .unwrap();
        store.activate_workspace_profile(&profile.id).unwrap();
        (store, profile.id)
    }

    fn find(snap: &Snapshot, name: &str) -> i64 {
        snap.nodes
            .iter()
            .find(|n| n.name_norm == normalize(name))
            .unwrap_or_else(|| panic!("node {name}"))
            .id
    }

    #[test]
    fn normalize_collapses_case_and_whitespace() {
        assert_eq!(normalize("Forms"), normalize("forms "));
        assert_eq!(normalize("  Sweet   Forms\t"), "sweet forms");
    }

    #[test]
    fn resolution_order_exact_alias_path_other() {
        let (store, ws) = setup();
        ensure_nodes(
            &store,
            &ws,
            &json!({"product":"Sweet Forms","feature":"Builder"}),
        )
        .unwrap();
        let snap = snapshot(&store, &ws).unwrap();
        let forms = find(&snap, "Sweet Forms");
        let builder = find(&snap, "Builder");

        let r = resolve(
            &json!({"product":"sweet  FORMS","feature":"builder"}),
            &snap,
        );
        assert_eq!(
            (r.product_id, r.feature_id, r.via),
            (Some(forms), Some(builder), Via::Exact)
        );

        let legacy = resolve(&json!({"product":"Sweet Forms","module":"Builder"}), &snap);
        assert_eq!(legacy.feature_id, Some(builder));

        let other = resolve(&json!({"product":"Unknown"}), &snap);
        assert_eq!((other.product_id, other.via), (None, Via::Other));

        let a = learn_path(&store, &ws, builder, "repo", "apps/forms/builder").unwrap();
        let _ = a;
        let snap = snapshot(&store, &ws).unwrap();
        let by_path = resolve(
            &json!({"repo":"repo","paths":["apps/forms/builder/src"]}),
            &snap,
        );
        assert_eq!(
            (by_path.product_id, by_path.feature_id, by_path.via),
            (Some(forms), Some(builder), Via::Path)
        );
        // prefix must respect segment boundaries
        let no = resolve(
            &json!({"repo":"repo","paths":["apps/forms/builder2"]}),
            &snap,
        );
        assert_eq!(no.via, Via::Other);
    }

    #[test]
    fn exact_beats_alias_and_alias_beats_path() {
        let (store, ws) = setup();
        ensure_nodes(&store, &ws, &json!({"product":"Sweet Forms"})).unwrap();
        ensure_nodes(&store, &ws, &json!({"product":"FORMS"})).unwrap();
        let snap = snapshot(&store, &ws).unwrap();
        let (forms, short) = (find(&snap, "Sweet Forms"), find(&snap, "FORMS"));
        merge(&store, &ws, short, forms).unwrap();
        learn_path(&store, &ws, forms, "r", "x").unwrap();
        let snap = snapshot(&store, &ws).unwrap();
        let r = resolve(&json!({"product":"forms","repo":"r","paths":["x"]}), &snap);
        assert_eq!((r.product_id, r.via), (Some(forms), Via::Alias));
    }

    #[test]
    fn monorepo_resolves_products_by_name_and_path() {
        let (store, ws) = setup();
        ensure_nodes(
            &store,
            &ws,
            &json!({"repo":"SweetNext","product":"Sweet Next"}),
        )
        .unwrap();
        ensure_nodes(
            &store,
            &ws,
            &json!({"repo":"SweetNext","product":"Sweet CRM"}),
        )
        .unwrap();
        let snap = snapshot(&store, &ws).unwrap();
        let (next, crm) = (find(&snap, "Sweet Next"), find(&snap, "Sweet CRM"));
        learn_path(&store, &ws, next, "SweetNext", "apps/next").unwrap();
        learn_path(&store, &ws, crm, "SweetNext", "apps/crm").unwrap();
        let snap = snapshot(&store, &ws).unwrap();

        let by_name = resolve(&json!({"repo":"SweetNext","product":"sweet crm"}), &snap);
        assert_eq!((by_name.product_id, by_name.via), (Some(crm), Via::Exact));
        let by_path = resolve(
            &json!({"repo":"SweetNext","paths":["apps/next","docs"]}),
            &snap,
        );
        assert_eq!((by_path.product_id, by_path.via), (Some(next), Via::Path));
        let by_path = resolve(&json!({"repo":"sweetnext","paths":["apps/crm/api"]}), &snap);
        assert_eq!(by_path.product_id, Some(crm));
        let other_repo = resolve(&json!({"repo":"Elsewhere","paths":["apps/crm"]}), &snap);
        assert_eq!(other_repo.via, Via::Other);
    }

    #[test]
    fn longest_path_prefix_wins() {
        let (store, ws) = setup();
        ensure_nodes(&store, &ws, &json!({"product":"A","feature":"F"})).unwrap();
        let snap = snapshot(&store, &ws).unwrap();
        let (a, f) = (find(&snap, "A"), find(&snap, "F"));
        learn_path(&store, &ws, a, "r", "apps").unwrap();
        learn_path(&store, &ws, f, "r", "apps/f").unwrap();
        let snap = snapshot(&store, &ws).unwrap();
        let r = resolve(&json!({"repo":"r","paths":["apps/f/x"]}), &snap);
        assert_eq!((r.product_id, r.feature_id), (Some(a), Some(f)));
    }

    #[test]
    fn merge_forms_into_sweet_forms_then_undo() {
        let (store, ws) = setup();
        ensure_nodes(&store, &ws, &json!({"product":"Sweet Forms"})).unwrap();
        ensure_nodes(&store, &ws, &json!({"product":"FORMS","feature":"Builder"})).unwrap();
        let snap = snapshot(&store, &ws).unwrap();
        let (target, source) = (find(&snap, "Sweet Forms"), find(&snap, "FORMS"));
        let tidy = merge(&store, &ws, source, target).unwrap();

        let snap = snapshot(&store, &ws).unwrap();
        assert!(snap.node(source).is_none());
        let r = resolve(&json!({"product":"FORMS","feature":"Builder"}), &snap);
        assert_eq!((r.product_id, r.via), (Some(target), Via::Alias));
        assert!(r.feature_id.is_some());
        // ensure_nodes must not resurrect FORMS
        assert!(
            ensure_nodes(&store, &ws, &json!({"product":"forms"}))
                .unwrap()
                .is_empty()
        );

        undo(&store, tidy).unwrap();
        let snap = snapshot(&store, &ws).unwrap();
        assert!(snap.node(source).is_some());
        let r = resolve(&json!({"product":"FORMS","feature":"Builder"}), &snap);
        assert_eq!((r.product_id, r.via), (Some(source), Via::Exact));
        assert!(undo(&store, tidy).is_err());
    }

    #[test]
    fn rename_move_and_learn_path_undo() {
        let (store, ws) = setup();
        ensure_nodes(&store, &ws, &json!({"product":"A","feature":"F"})).unwrap();
        ensure_nodes(&store, &ws, &json!({"product":"B"})).unwrap();
        let snap = snapshot(&store, &ws).unwrap();
        let (a, b, f) = (find(&snap, "A"), find(&snap, "B"), find(&snap, "F"));

        let t = rename(&store, &ws, a, "Alpha").unwrap();
        assert_eq!(
            snapshot(&store, &ws).unwrap().node(a).unwrap().name,
            "Alpha"
        );
        undo(&store, t).unwrap();
        assert_eq!(snapshot(&store, &ws).unwrap().node(a).unwrap().name, "A");

        let t = move_node(&store, &ws, f, Some(b)).unwrap();
        assert_eq!(
            snapshot(&store, &ws).unwrap().node(f).unwrap().parent_id,
            Some(b)
        );
        undo(&store, t).unwrap();
        assert_eq!(
            snapshot(&store, &ws).unwrap().node(f).unwrap().parent_id,
            Some(a)
        );

        let t = learn_path(&store, &ws, a, "r", "p").unwrap();
        assert_eq!(snapshot(&store, &ws).unwrap().path_rules.len(), 1);
        undo(&store, t).unwrap();
        assert!(snapshot(&store, &ws).unwrap().path_rules.is_empty());
    }

    #[test]
    fn ensure_nodes_is_idempotent_and_flags_new() {
        let (store, ws) = setup();
        let meta = json!({"product":"Forms","module":"Builder"});
        assert_eq!(ensure_nodes(&store, &ws, &meta).unwrap().len(), 2);
        assert!(ensure_nodes(&store, &ws, &meta).unwrap().is_empty());
        assert!(
            ensure_nodes(
                &store,
                &ws,
                &json!({"product":"forms ","feature":" builder"})
            )
            .unwrap()
            .is_empty()
        );
        let snap = snapshot(&store, &ws).unwrap();
        assert_eq!(snap.nodes.len(), 2);
        assert!(snap.nodes.iter().all(|n| n.is_new));
        assert!(!is_new("2000-01-01T00:00:00+00:00"));
    }
    #[test]
    fn ingest_grows_the_tree_and_backfill_is_idempotent() {
        let (store, ws) = setup();
        store
            .insert_event(crate::models::LogEventInput {
                source: "codex/test".into(),
                level: None,
                timestamp: None,
                message: "Did a thing".into(),
                metadata: json!({"product":"Sweet Forms","feature":"Builder"})
                    .as_object()
                    .cloned(),
                fingerprint: None,
            })
            .unwrap();
        assert_eq!(snapshot(&store, &ws).unwrap().nodes.len(), 2);
        // Not empty: nothing to backfill.
        assert_eq!(backfill_if_empty(&store, &ws, 90).unwrap(), 0);
        store
            .connect()
            .unwrap()
            .execute("DELETE FROM space_nodes", [])
            .unwrap();
        assert_eq!(backfill_if_empty(&store, &ws, 90).unwrap(), 2);
        assert_eq!(backfill_if_empty(&store, &ws, 90).unwrap(), 0);
        assert_eq!(snapshot(&store, &ws).unwrap().nodes.len(), 2);
    }

    #[test]
    fn variant_hints_pair_close_sibling_names() {
        let (store, ws) = setup();
        for p in ["Sweet Forms", "SweetForms", "Billing", "Bill"] {
            ensure_nodes(&store, &ws, &json!({ "product": p })).unwrap();
        }
        let snap = snapshot(&store, &ws).unwrap();
        let hints = variant_hints(&snap);
        assert_eq!(
            hints,
            vec![
                (find(&snap, "SweetForms"), find(&snap, "Sweet Forms")),
                (find(&snap, "Bill"), find(&snap, "Billing")),
            ]
        );
    }
}
