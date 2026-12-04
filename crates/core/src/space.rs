//! Space: a workspace-level tree of products and features that raw event
//! metadata is resolved against at read time. Events are never rewritten.

use anyhow::{Context, Result};
use chrono::{DateTime, Duration, Utc};
use std::path::Path;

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
    /// Pairs `(low id, high id)` the owner said are not the same thing.
    pub dismissed: Vec<(i64, i64)>,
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

const MAX_NAME_LEN: usize = 60;

/// A trimmed, whitespace-collapsed string value, or None when empty or too long.
fn clean_value(v: Option<&Value>) -> Option<String> {
    let d = v?
        .as_str()?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (!d.is_empty() && d.chars().count() <= MAX_NAME_LEN).then_some(d)
}

/// The product and feature display names an event stands for. Shared by
/// `ensure_nodes` and `resolve` so the two always agree.
///
/// Product: first of `product`, `project`, `repo`. Feature: `feature`, else
/// `module`, else the first `modules` element that is not just the product,
/// project or repo name.
pub fn identity(meta: &Value) -> (Option<String>, Option<String>) {
    let get = |k: &str| clean_value(meta.get(k));
    let product = get("product")
        .or_else(|| get("project"))
        .or_else(|| get("repo"));
    let taken: Vec<String> = [product.clone(), get("project"), get("repo")]
        .into_iter()
        .flatten()
        .map(|v| squash(&normalize(&v)))
        .collect();
    let usable = |v: &String| !taken.contains(&squash(&normalize(v)));
    let feature = get("feature")
        .or_else(|| get("module").filter(usable))
        .or_else(|| {
            meta.get("modules")?
                .as_array()?
                .iter()
                .filter_map(|m| clean_value(Some(m)))
                .find(usable)
        });
    (product, feature)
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

    /// True when `id` is `ancestor` or sits anywhere below it.
    fn descends(&self, id: i64, ancestor: i64) -> bool {
        let mut cur = Some(id);
        for _ in 0..64 {
            match cur {
                Some(c) if c == ancestor => return true,
                Some(c) => cur = self.node(c).and_then(|n| n.parent_id),
                None => return false,
            }
        }
        false
    }

    /// The nearest product at or above `id`.
    fn product_of(&self, id: i64) -> Option<i64> {
        let mut cur = Some(id);
        for _ in 0..64 {
            let n = self.node(cur?)?;
            if n.kind == "product" {
                return Some(n.id);
            }
            cur = n.parent_id;
        }
        None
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

    let (id_product, id_feature) = identity(event_meta);
    if let Some(raw) = id_product.as_deref().map(normalize) {
        // Products are found by name or alias wherever they sit (under an
        // imported group or at the top level).
        if let Some(n) = snapshot.by_name("product", None, &raw) {
            product_id = Some(n.id);
            bump(Via::Exact, &mut via);
        } else if let Some(n) = snapshot.by_alias("product", "product", &raw) {
            product_id = Some(n.id);
            bump(Via::Alias, &mut via);
        }
    }

    if let Some(raw) = id_feature.as_deref().map(normalize) {
        let in_scope = |n: &Node| product_id.is_none_or(|p| snapshot.descends(n.id, p));
        if let Some(n) = snapshot
            .nodes
            .iter()
            .find(|n| n.kind == "feature" && n.name_norm == raw && in_scope(n))
        {
            feature_id = Some(n.id);
            bump(Via::Exact, &mut via);
        } else if let Some(n) = snapshot
            .aliases
            .iter()
            .filter(|a| a.raw_field == "feature" && a.raw_value_norm == raw)
            .filter_map(|a| snapshot.node(a.node_id))
            .find(|n| n.kind == "feature" && in_scope(n))
        {
            feature_id = Some(n.id);
            bump(Via::Alias, &mut via);
        }
        if let (Some(f), None) = (feature_id, product_id) {
            product_id = snapshot.product_of(f);
        }
    }

    if (product_id.is_none() || feature_id.is_none())
        && let Some(node) = path_node(event_meta, snapshot)
    {
        {
            let (p, f) = if node.kind == "feature" {
                (snapshot.product_of(node.id), Some(node.id))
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
    let mut dismissed_stmt =
        conn.prepare("SELECT a_id,b_id FROM space_hint_dismissals WHERE workspace_id=?1")?;
    let dismissed = dismissed_stmt
        .query_map(params![workspace], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Snapshot {
        nodes,
        aliases,
        path_rules,
        dismissed,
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
    // Take the write lock up front: a read-then-write deferred transaction fails
    // at once with "database is locked" when another writer committed meanwhile.
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut created = Vec::new();
    let snap = load_snapshot(&tx, workspace)?;

    let (id_product, id_feature) = identity(event_meta);
    let mut product_id = None;
    if let Some(name) = id_product {
        let raw = normalize(&name);
        let existing = snap
            .by_name("product", None, &raw)
            .or_else(|| snap.by_alias("product", "product", &raw))
            .map(|n| n.id);
        product_id = match existing {
            Some(id) => Some(id),
            None => {
                let id = insert_node(&tx, workspace, None, "product", &name)?;
                created.push(id);
                Some(id)
            }
        };
    }
    if let Some(name) = id_feature {
        let raw = normalize(&name);
        let in_scope = |n: &Node| match product_id {
            Some(p) => snap.descends(n.id, p),
            None => n.parent_id.is_none(),
        };
        let existing = snap
            .nodes
            .iter()
            .find(|n| n.kind == "feature" && n.name_norm == raw && in_scope(n))
            .map(|n| n.id)
            .or_else(|| {
                snap.aliases
                    .iter()
                    .filter(|a| a.raw_field == "feature" && a.raw_value_norm == raw)
                    .filter_map(|a| snap.node(a.node_id))
                    .find(|n| n.kind == "feature" && in_scope(n))
                    .map(|n| n.id)
            });
        if existing.is_none() {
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

/// A change refused for a reason the owner can act on. Its text is plain
/// language and safe to show on the page.
#[derive(Debug)]
pub struct Conflict(pub String);

impl std::fmt::Display for Conflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Conflict {}

fn conflict<T>(message: impl Into<String>) -> Result<T> {
    Err(anyhow::Error::new(Conflict(message.into())))
}

/// The plain-language text of a [`Conflict`] error, if it is one.
pub fn conflict_message(error: &anyhow::Error) -> Option<&str> {
    error.downcast_ref::<Conflict>().map(|c| c.0.as_str())
}

/// Whether the error came from the database rather than from a plain rule.
pub fn is_database_error(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| cause.is::<rusqlite::Error>())
}

/// Fail with a conflict when a live node under `parent` already has this name.
fn ensure_name_free(
    conn: &Connection,
    workspace: &str,
    parent: Option<i64>,
    display: &str,
    except: i64,
) -> Result<()> {
    let taken: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM space_nodes
           WHERE workspace_id=?1 AND COALESCE(parent_id,0)=COALESCE(?2,0)
             AND name_norm=?3 AND archived_at IS NULL AND id!=?4)",
        params![workspace, parent, normalize(display), except],
        |r| r.get(0),
    )?;
    if taken {
        return conflict(format!("Another item here is already called {display}."));
    }
    Ok(())
}

/// Rename a node. The old name stays as an alias so agents that still send
/// it do not create a duplicate. Returns the tidy id.
pub fn rename(store: &Store, workspace: &str, node_id: i64, new_name: &str) -> Result<i64> {
    anyhow::ensure!(
        !normalize(new_name).is_empty(),
        "node name must not be empty"
    );
    let mut conn = store.connect()?;
    let tx = conn.transaction()?;
    let (old, parent, kind) = node_row(&tx, workspace, node_id)?;
    let display = new_name.split_whitespace().collect::<Vec<_>>().join(" ");
    ensure_name_free(&tx, workspace, parent, &display, node_id)?;
    tx.execute(
        "UPDATE space_nodes SET name=?1,name_norm=?2 WHERE id=?3",
        params![display, normalize(&display), node_id],
    )?;
    let alias_id = if normalize(&old) == normalize(&display) {
        None
    } else {
        tx.execute(
            "INSERT INTO space_aliases(workspace_id,node_id,raw_field,raw_value_norm,created_at)
             VALUES(?1,?2,?3,?4,?5)",
            params![workspace, node_id, kind, normalize(&old), now()],
        )?;
        Some(tx.last_insert_rowid())
    };
    let id = log_tidy(
        &tx,
        workspace,
        "rename",
        Some(node_id),
        &json!({"old_name": old, "new_name": display, "alias_id": alias_id}),
    )?;
    tx.commit()?;
    Ok(id)
}

fn live_children(conn: &Connection, parent: i64) -> Result<Vec<(i64, String)>> {
    let mut stmt = conn.prepare(
        "SELECT id,name_norm FROM space_nodes WHERE parent_id=?1 AND archived_at IS NULL ORDER BY id",
    )?;
    let rows = stmt
        .query_map(params![parent], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn node_ids(conn: &Connection, sql: &str, id: i64) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt
        .query_map(params![id], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    Ok(rows)
}

/// Merge `source` into `target` inside an open transaction. Same-named
/// children are merged into the target's child, recursively. Returns the
/// payload needed to undo it, nested merges included.
fn merge_in_tx(conn: &Connection, workspace: &str, source: i64, target: i64) -> Result<Value> {
    let (src_name, src_parent, src_kind) = node_row(conn, workspace, source)?;
    let (_, _, tgt_kind) = node_row(conn, workspace, target)?;
    anyhow::ensure!(
        src_kind == tgt_kind,
        "can only merge nodes of the same kind"
    );

    let target_children = live_children(conn, target)?;
    let mut nested = Vec::new();
    for (child, norm) in live_children(conn, source)? {
        if let Some((twin, _)) = target_children.iter().find(|(_, n)| *n == norm) {
            nested.push(merge_in_tx(conn, workspace, child, *twin)?);
        }
    }
    let children = node_ids(
        conn,
        "SELECT id FROM space_nodes WHERE parent_id=?1 AND archived_at IS NULL",
        source,
    )?;
    let aliases = node_ids(
        conn,
        "SELECT id FROM space_aliases WHERE node_id=?1 AND removed_at IS NULL",
        source,
    )?;
    let rules = node_ids(
        conn,
        "SELECT id FROM space_path_rules WHERE node_id=?1 AND removed_at IS NULL",
        source,
    )?;
    for c in &children {
        conn.execute(
            "UPDATE space_nodes SET parent_id=?1 WHERE id=?2",
            params![target, c],
        )?;
    }
    conn.execute(
        "UPDATE space_aliases SET node_id=?1 WHERE node_id=?2 AND removed_at IS NULL",
        params![target, source],
    )?;
    conn.execute(
        "UPDATE space_path_rules SET node_id=?1 WHERE node_id=?2 AND removed_at IS NULL",
        params![target, source],
    )?;
    conn.execute(
        "UPDATE space_nodes SET archived_at=?1 WHERE id=?2",
        params![now(), source],
    )?;
    conn.execute(
        "INSERT INTO space_aliases(workspace_id,node_id,raw_field,raw_value_norm,created_at)
         VALUES(?1,?2,?3,?4,?5)",
        params![workspace, target, src_kind, normalize(&src_name), now()],
    )?;
    let alias_id = conn.last_insert_rowid();
    Ok(json!({
        "source_id": source, "target_id": target, "source_parent_id": src_parent,
        "alias_id": alias_id, "moved_children": children,
        "moved_aliases": aliases, "moved_rules": rules, "nested": nested,
    }))
}

/// Merge `source` into `target`: archive the source, alias its name to the
/// target and carry its children, aliases and path rules over.
pub fn merge(store: &Store, workspace: &str, source: i64, target: i64) -> Result<i64> {
    anyhow::ensure!(source != target, "cannot merge a node into itself");
    let mut conn = store.connect()?;
    let tx = conn.transaction()?;
    let payload = merge_in_tx(&tx, workspace, source, target)?;
    let id = log_tidy(&tx, workspace, "merge", Some(source), &payload)?;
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
    let (name, old_parent, kind) = node_row(&tx, workspace, node_id)?;
    if let Some(p) = new_parent {
        anyhow::ensure!(p != node_id, "cannot move a node under itself");
        let (_, _, pkind) = node_row(&tx, workspace, p)?;
        anyhow::ensure!(
            pkind == "product" && kind == "feature",
            "only features can be moved, and only under a product"
        );
    }
    ensure_name_free(&tx, workspace, new_parent, &name, node_id)?;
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

/// Every node a tidy entry touched: subject, merge source/target, moved
/// children (nested merges included) and old/new parents.
fn touched_nodes(subject: Option<i64>, p: &Value, out: &mut Vec<i64>) {
    out.extend(subject);
    for key in ["source_id", "target_id", "old_parent_id", "new_parent_id"] {
        out.extend(p[key].as_i64());
    }
    out.extend(ids(p, "moved_children"));
    out.extend(ids(p, "created_ids"));
    out.extend(ids(p, "linked_ids"));
    out.extend(ids(p, "reparented_ids"));
    if let Some(nested) = p["nested"].as_array() {
        for n in nested {
            touched_nodes(None, n, out);
        }
    }
}

fn undo_merge(conn: &Connection, workspace: &str, p: &Value, ts: &str) -> Result<()> {
    let source = p["source_id"].as_i64().context("source_id")?;
    let (src_name, _, _) = node_row(conn, workspace, source)?;
    ensure_name_free(
        conn,
        workspace,
        p["source_parent_id"].as_i64(),
        &src_name,
        source,
    )?;
    conn.execute(
        "UPDATE space_nodes SET archived_at=NULL WHERE id=?1",
        params![source],
    )?;
    conn.execute(
        "UPDATE space_aliases SET removed_at=?1 WHERE id=?2",
        params![ts, p["alias_id"].as_i64()],
    )?;
    for (key, table) in [
        ("moved_aliases", "space_aliases"),
        ("moved_rules", "space_path_rules"),
    ] {
        for id in ids(p, key) {
            conn.execute(
                &format!("UPDATE {table} SET node_id=?1 WHERE id=?2"),
                params![source, id],
            )?;
        }
    }
    for id in ids(p, "moved_children") {
        conn.execute(
            "UPDATE space_nodes SET parent_id=?1 WHERE id=?2",
            params![source, id],
        )?;
    }
    if let Some(nested) = p["nested"].as_array() {
        for n in nested.iter().rev() {
            undo_merge(conn, workspace, n, ts)?;
        }
    }
    Ok(())
}

/// Undo a tidy action. Fails if it was already undone, or if a newer change
/// that is still in effect touched the same nodes.
pub fn undo(store: &Store, tidy_id: i64) -> Result<()> {
    let mut conn = store.connect()?;
    let tx = conn.transaction()?;
    let (workspace, action, node_id, payload, undone): (
        String,
        String,
        Option<i64>,
        String,
        Option<String>,
    ) = tx
        .query_row(
            "SELECT workspace_id,action,node_id,payload_json,undone_at FROM space_tidy_log WHERE id=?1",
            params![tidy_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?
        .with_context(|| format!("tidy {tidy_id} not found"))?;
    anyhow::ensure!(undone.is_none(), "tidy {tidy_id} was already undone");
    let p: Value = serde_json::from_str(&payload)?;

    let mut mine = Vec::new();
    touched_nodes(node_id, &p, &mut mine);
    let later = {
        let mut stmt = tx.prepare(
            "SELECT node_id,payload_json FROM space_tidy_log
             WHERE workspace_id=?1 AND id>?2 AND undone_at IS NULL",
        )?;
        stmt.query_map(params![workspace, tidy_id], |r| {
            Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (subject, later_payload) in later {
        let lp: Value = serde_json::from_str(&later_payload).unwrap_or(Value::Null);
        let mut theirs = Vec::new();
        touched_nodes(subject, &lp, &mut theirs);
        if theirs.iter().any(|id| mine.contains(id)) {
            return conflict("Undo the newer change first.");
        }
    }

    let ts = now();
    match action.as_str() {
        "rename" => {
            let old = p["old_name"].as_str().unwrap_or_default();
            let id = node_id.context("node_id")?;
            let (_, parent, _) = node_row(&tx, &workspace, id)?;
            ensure_name_free(&tx, &workspace, parent, old, id)?;
            tx.execute(
                "UPDATE space_nodes SET name=?1,name_norm=?2 WHERE id=?3",
                params![old, normalize(old), id],
            )?;
            if let Some(alias) = p["alias_id"].as_i64() {
                tx.execute(
                    "UPDATE space_aliases SET removed_at=?1 WHERE id=?2",
                    params![ts, alias],
                )?;
            }
        }
        "merge" => undo_merge(&tx, &workspace, &p, &ts)?,
        "import" => undo_import(&tx, &workspace, &p, &ts)?,
        "move" => {
            let id = node_id.context("node_id")?;
            let (name, _, _) = node_row(&tx, &workspace, id)?;
            let old_parent = p["old_parent_id"].as_i64();
            ensure_name_free(&tx, &workspace, old_parent, &name, id)?;
            tx.execute(
                "UPDATE space_nodes SET parent_id=?1 WHERE id=?2",
                params![old_parent, id],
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
            "import" => format!(
                "Imported {} notes from your notes folder",
                p["notes"].as_u64().unwrap_or(0)
            ),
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

/// Bump to make the backfill run once more on existing databases.
pub const BACKFILL_VERSION: i64 = 2;
const BACKFILL_PAGE: i64 = 500;

/// One-time (per version) backfill: create nodes from every event of the last
/// `days` days. Idempotent; a marker row records the version that completed.
pub fn backfill_if_needed(store: &Store, workspace: &str, days: i64) -> Result<usize> {
    backfill_versioned(store, workspace, days, BACKFILL_VERSION)
}

fn backfill_versioned(store: &Store, workspace: &str, days: i64, version: i64) -> Result<usize> {
    // One backfill at a time per process; concurrent page loads just wait.
    static RUNNING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    let conn = store.connect()?;
    let done: Option<i64> = conn
        .query_row(
            "SELECT version FROM space_backfill_state WHERE workspace_id=?1",
            params![workspace],
            |r| r.get(0),
        )
        .optional()?;
    if done.is_some_and(|v| v >= version) {
        return Ok(0);
    }
    let since = (Utc::now() - Duration::days(days)).to_rfc3339();
    let mut created = 0;
    let mut offset = 0i64;
    loop {
        let mut stmt = conn.prepare(
            "SELECT metadata_json FROM log_events WHERE timestamp >= ?1
             ORDER BY timestamp ASC, id ASC LIMIT ?2 OFFSET ?3",
        )?;
        let metas = stmt
            .query_map(params![since, BACKFILL_PAGE, offset], |r| {
                r.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        for raw in &metas {
            let Ok(meta) = serde_json::from_str::<Value>(raw) else {
                continue;
            };
            if identity(&meta) == (None, None) {
                continue;
            }
            created += ensure_nodes(store, workspace, &meta)?.len();
        }
        if (metas.len() as i64) < BACKFILL_PAGE {
            break;
        }
        offset += BACKFILL_PAGE;
    }
    conn.execute(
        "INSERT INTO space_backfill_state(workspace_id, done_at, version) VALUES(?1,?2,?3)
         ON CONFLICT(workspace_id) DO UPDATE SET done_at=excluded.done_at, version=excluded.version",
        params![workspace, now(), version],
    )?;
    Ok(created)
}

fn squash(norm: &str) -> String {
    norm.chars().filter(|c| c.is_alphanumeric()).collect()
}

/// Remember that two nodes are not the same thing, so no hint is shown for
/// them again.
pub fn dismiss_hint(store: &Store, workspace: &str, a: i64, b: i64) -> Result<()> {
    let (low, high) = (a.min(b), a.max(b));
    let conn = store.connect()?;
    node_row(&conn, workspace, low)?;
    node_row(&conn, workspace, high)?;
    conn.execute(
        "INSERT OR IGNORE INTO space_hint_dismissals(workspace_id,a_id,b_id,created_at)
         VALUES(?1,?2,?3,?4)",
        params![workspace, low, high, now()],
    )?;
    Ok(())
}

/// Pairs `(variant, target)` of same-kind siblings whose names look like the
/// same thing: equal after dropping spaces and punctuation, or the shorter
/// squashed name (at least 4 characters) is a prefix of the longer. Pairs the
/// owner dismissed are left out. The newer node is the variant.
pub fn variant_hints(snapshot: &Snapshot) -> Vec<(i64, i64)> {
    let mut hints = Vec::new();
    for (i, a) in snapshot.nodes.iter().enumerate() {
        for b in &snapshot.nodes[i + 1..] {
            if a.kind != b.kind || a.parent_id != b.parent_id {
                continue;
            }
            if snapshot
                .dismissed
                .contains(&(a.id.min(b.id), a.id.max(b.id)))
            {
                continue;
            }
            let (sa, sb) = (squash(&a.name_norm), squash(&b.name_norm));
            let (short, long) = if sa.chars().count() <= sb.chars().count() {
                (&sa, &sb)
            } else {
                (&sb, &sa)
            };
            if sa == sb || (short.chars().count() >= 4 && long.starts_with(short.as_str())) {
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

/// Ids of `id` and all its active descendants, at any depth.
pub fn subtree(snapshot: &Snapshot, id: i64) -> Vec<i64> {
    let mut ids = vec![id];
    let mut next = 0;
    while next < ids.len() && ids.len() <= snapshot.nodes.len() {
        let parent = ids[next];
        next += 1;
        ids.extend(
            snapshot
                .nodes
                .iter()
                .filter(|n| n.parent_id == Some(parent) && !ids.contains(&n.id))
                .map(|n| n.id)
                .collect::<Vec<_>>(),
        );
    }
    ids
}

// ---------------------------------------------------------------------------
// Vault import
// ---------------------------------------------------------------------------

/// Folders of the vault that Space learns from by default.
pub const DEFAULT_IMPORT_ROOTS: [&str; 2] = ["03 Products", "02 Engineering"];
/// Largest body kept for one note.
pub const IMPORT_BODY_CAP: usize = 200 * 1024;
const IMPORT_READ_LIMIT: u64 = 1024 * 1024;
const IMPORT_MAX_NOTES: usize = 2000;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportSummary {
    pub run_id: i64,
    pub tidy_id: Option<i64>,
    /// Markdown notes read from the folder.
    pub notes: usize,
    pub nodes_created: usize,
    /// Existing nodes (for example grown from events) that were reused.
    pub nodes_reused: usize,
    pub bodies_updated: usize,
    pub aliases_added: usize,
    pub skipped: Vec<String>,
    pub missing_roots: Vec<String>,
}

impl ImportSummary {
    pub fn to_json(&self) -> Value {
        json!({
            "run_id": self.run_id, "tidy_id": self.tidy_id, "notes": self.notes,
            "nodes_created": self.nodes_created, "nodes_reused": self.nodes_reused,
            "bodies_updated": self.bodies_updated, "aliases_added": self.aliases_added,
            "skipped": self.skipped, "missing_roots": self.missing_roots,
        })
    }
}

#[derive(Debug, Clone, Default)]
struct ParsedNote {
    path: String,
    digest: String,
    body: String,
    aliases: Vec<String>,
    tags: Vec<String>,
}

fn yaml_strings(v: Option<&serde_yaml::Value>) -> Vec<String> {
    match v {
        Some(serde_yaml::Value::String(s)) => s
            .split(',')
            .map(|t| t.trim().trim_start_matches('#').to_owned())
            .filter(|t| !t.is_empty())
            .collect(),
        Some(serde_yaml::Value::Sequence(items)) => items
            .iter()
            .filter_map(|i| i.as_str())
            .map(|t| t.trim().trim_start_matches('#').to_owned())
            .filter(|t| !t.is_empty())
            .collect(),
        _ => Vec::new(),
    }
}

/// Split YAML front matter off a note. Returns `(yaml, body)`.
fn split_front_matter(content: &str) -> (Option<&str>, &str) {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let Some(rest) = content
        .strip_prefix("---\n")
        .or_else(|| content.strip_prefix("---\r\n"))
    else {
        return (None, content);
    };
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        if matches!(line.trim_end(), "---" | "...") {
            return (Some(&rest[..offset]), &rest[offset + line.len()..]);
        }
        offset += line.len();
    }
    (None, content)
}

fn cap_body(body: &str) -> String {
    let body = body.trim_start_matches(['\r', '\n']);
    if body.len() <= IMPORT_BODY_CAP {
        return body.to_owned();
    }
    let mut end = IMPORT_BODY_CAP;
    while !body.is_char_boundary(end) {
        end -= 1;
    }
    body[..end].to_owned()
}

fn parse_note(path: &str, content: &str, digest: String) -> ParsedNote {
    let (yaml, body) = split_front_matter(content);
    let meta = yaml
        .and_then(|y| serde_yaml::from_str::<serde_yaml::Value>(y).ok())
        .unwrap_or(serde_yaml::Value::Null);
    let mut aliases = yaml_strings(meta.get("aliases"));
    aliases.extend(yaml_strings(meta.get("alias")));
    ParsedNote {
        path: path.to_owned(),
        digest,
        body: cap_body(body),
        aliases,
        tags: yaml_strings(meta.get("tags")),
    }
}

fn group_name(root: &str) -> String {
    let last = root.rsplit('/').next().unwrap_or(root);
    let stripped = last.trim_start_matches(|c: char| c.is_ascii_digit() || c == '-' || c == '_');
    let name = stripped.trim();
    if name.is_empty() { last } else { name }.to_owned()
}

#[derive(Default)]
struct ImportLog {
    created: Vec<i64>,
    reparented: Vec<(i64, Option<i64>)>,
    linked: Vec<i64>,
    alias_ids: Vec<i64>,
    summary: ImportSummary,
}

struct ImportRow {
    id: i64,
    name_norm: String,
    kind: String,
}

fn live_node_rows(
    conn: &Connection,
    workspace: &str,
    parent: Option<i64>,
) -> Result<Vec<ImportRow>> {
    let mut stmt = conn.prepare(
        "SELECT id,name_norm,kind FROM space_nodes
         WHERE workspace_id=?1 AND COALESCE(parent_id,0)=COALESCE(?2,0) AND archived_at IS NULL
         ORDER BY id",
    )?;
    Ok(stmt
        .query_map(params![workspace, parent], |r| {
            Ok(ImportRow {
                id: r.get(0)?,
                name_norm: r.get(1)?,
                kind: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}

fn alias_node_ids(conn: &Connection, workspace: &str, field: &str, norm: &str) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare(
        "SELECT node_id FROM space_aliases
         WHERE workspace_id=?1 AND raw_field=?2 AND raw_value_norm=?3 AND removed_at IS NULL",
    )?;
    Ok(stmt
        .query_map(params![workspace, field, norm], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Find or create the node for one folder or note under `parent`.
/// `level_one` is a product-level folder, which may also adopt an
/// event-grown top-level product (matched by name, alias or squashed name).
#[allow(clippy::too_many_arguments)]
fn import_node(
    tx: &Connection,
    workspace: &str,
    log: &mut ImportLog,
    parent: Option<i64>,
    kind: &str,
    name: &str,
    candidates: &[String],
    source_path: &str,
    level_one: bool,
) -> Result<i64> {
    let is_group = kind == "group";
    let by_path: Option<i64> = tx
        .query_row(
            "SELECT id FROM space_nodes WHERE workspace_id=?1 AND source_note_path=?2
               AND archived_at IS NULL ORDER BY id LIMIT 1",
            params![workspace, source_path],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(id) = by_path {
        log.summary.nodes_reused += 1;
        return Ok(id);
    }
    let norms: Vec<String> = std::iter::once(name)
        .chain(candidates.iter().map(String::as_str))
        .map(normalize)
        .collect();
    let squashed: Vec<String> = norms.iter().map(|n| squash(n)).collect();
    let matches_name = |row: &ImportRow| {
        (row.kind == "group") == is_group
            && (norms.contains(&row.name_norm) || squashed.contains(&squash(&row.name_norm)))
    };

    let mut found = live_node_rows(tx, workspace, parent)?
        .iter()
        .find(|row| matches_name(row))
        .map(|row| row.id);
    if found.is_none() && level_one {
        // Adopt an event-grown top-level product and move it under the group.
        let top = live_node_rows(tx, workspace, None)?;
        let by_alias = |norm: &String| -> Result<Option<i64>> {
            Ok(alias_node_ids(tx, workspace, "product", norm)?
                .into_iter()
                .find(|id| top.iter().any(|r| r.id == *id && r.kind == "product")))
        };
        let mut adopt = top
            .iter()
            .find(|row| row.kind == "product" && matches_name(row))
            .map(|row| row.id);
        if adopt.is_none() {
            for norm in &norms {
                if let Some(id) = by_alias(norm)? {
                    adopt = Some(id);
                    break;
                }
            }
        }
        if let Some(id) = adopt {
            let taken = live_node_rows(tx, workspace, parent)?
                .iter()
                .any(|r| norms.contains(&r.name_norm));
            if !taken {
                tx.execute(
                    "UPDATE space_nodes SET parent_id=?1 WHERE id=?2",
                    params![parent, id],
                )?;
                log.reparented.push((id, None));
                found = Some(id);
            }
        }
    }
    if let Some(id) = found {
        log.summary.nodes_reused += 1;
        let linked = tx.execute(
            "UPDATE space_nodes SET source_note_path=?1 WHERE id=?2 AND source_note_path IS NULL",
            params![source_path, id],
        )?;
        if linked > 0 {
            log.linked.push(id);
        }
        return Ok(id);
    }
    tx.execute(
        "INSERT INTO space_nodes(workspace_id,parent_id,kind,name,name_norm,created_at,source_note_path)
         VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![workspace, parent, kind, name, normalize(name), now(), source_path],
    )?;
    let id = tx.last_insert_rowid();
    log.created.push(id);
    log.summary.nodes_created += 1;
    Ok(id)
}

/// Store a note's body, tags and aliases on its node. Updates only when the
/// digest changed (or no body was stored yet).
fn apply_note(
    tx: &Connection,
    workspace: &str,
    log: &mut ImportLog,
    node: i64,
    kind: &str,
    note: &ParsedNote,
) -> Result<()> {
    let old: Option<String> = tx.query_row(
        "SELECT source_digest FROM space_nodes WHERE id=?1",
        params![node],
        |r| r.get(0),
    )?;
    if old.as_deref() != Some(note.digest.as_str()) {
        let tags = serde_json::to_string(&note.tags)?;
        tx.execute(
            "UPDATE space_nodes SET body_md=?1,source_digest=?2,tags_json=?3,
               source_note_path=CASE WHEN source_note_path IS NULL OR source_note_path LIKE '%/'
                 THEN ?4 ELSE source_note_path END
             WHERE id=?5",
            params![note.body, note.digest, tags, note.path, node],
        )?;
        log.summary.bodies_updated += 1;
    }
    let name_norm: String = tx.query_row(
        "SELECT name_norm FROM space_nodes WHERE id=?1",
        params![node],
        |r| r.get(0),
    )?;
    for alias in &note.aliases {
        let norm = normalize(alias);
        if norm.is_empty()
            || norm == name_norm
            || !alias_node_ids(tx, workspace, kind, &norm)?.is_empty()
        {
            continue;
        }
        tx.execute(
            "INSERT INTO space_aliases(workspace_id,node_id,raw_field,raw_value_norm,created_at)
             VALUES(?1,?2,?3,?4,?5)",
            params![workspace, node, kind, norm, now()],
        )?;
        log.alias_ids.push(tx.last_insert_rowid());
        log.summary.aliases_added += 1;
    }
    Ok(())
}

/// Mirror the Markdown tree of a vault into Space. Reads only; the vault is
/// never changed and nothing in Space is deleted. Safe to run again.
///
/// Each root becomes a top-level `group`, each folder a node (first level
/// `product`, deeper `feature`), a folder note (`X/X.md`) becomes the folder's
/// body and every other note a leaf `feature`. Event-grown top-level products
/// with the same name or alias are adopted and moved under the group.
pub fn import_vault(
    store: &Store,
    workspace: &str,
    root: &Path,
    roots: &[&str],
) -> Result<ImportSummary> {
    use crate::workspace::InspectedWorkspace;
    use std::collections::BTreeMap;

    let started = now();
    let roots: Vec<&str> = if roots.is_empty() {
        DEFAULT_IMPORT_ROOTS.to_vec()
    } else {
        roots.to_vec()
    };
    let vault = InspectedWorkspace::inspect(root)?;
    let root_list: Vec<String> = roots.iter().map(|r| (*r).to_owned()).collect();
    let selection = vault.preview_markdown_sources(&root_list, &[], IMPORT_MAX_NOTES)?;
    let mut skipped = Vec::new();
    let mut notes: BTreeMap<String, ParsedNote> = BTreeMap::new();
    for source in &selection.sources {
        match vault.read_markdown_source(Path::new(&source.path), IMPORT_READ_LIMIT) {
            Ok(doc) => {
                notes.insert(
                    source.path.clone(),
                    parse_note(&source.path, &doc.content, doc.content_digest),
                );
            }
            Err(error) => skipped.push(format!("{}: {error}", source.path)),
        }
    }
    let normalized_roots =
        crate::workspace::normalize_knowledge_collection_paths(&root_list, &[])?.0;

    let mut conn = store.connect()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut log = ImportLog::default();
    log.summary.notes = notes.len();
    log.summary.skipped = skipped;
    log.summary.missing_roots = selection.missing_roots.clone();

    for root_path in normalized_roots {
        if selection.missing_roots.contains(&root_path) {
            continue;
        }
        let prefix = format!("{root_path}/");
        let group = import_node(
            &tx,
            workspace,
            &mut log,
            None,
            "group",
            &group_name(&root_path),
            &[],
            &prefix,
            false,
        )?;
        // Folders (with their folder notes), shallowest first.
        let mut folders: BTreeMap<String, Option<String>> = BTreeMap::new();
        for path in notes.keys().filter(|p| p.starts_with(&prefix)) {
            let rel: Vec<&str> = path[prefix.len()..].split('/').collect();
            for depth in 1..rel.len() {
                folders
                    .entry(format!("{prefix}{}", rel[..depth].join("/")))
                    .or_default();
            }
        }
        for path in notes.keys().filter(|p| p.starts_with(&prefix)) {
            let rel: Vec<&str> = path[prefix.len()..].split('/').collect();
            if rel.len() < 2 {
                continue;
            }
            let dir = rel[rel.len() - 2];
            let stem = rel[rel.len() - 1].trim_end_matches(".md");
            if normalize(dir) == normalize(stem) {
                let folder = format!("{prefix}{}", rel[..rel.len() - 1].join("/"));
                folders.insert(folder, Some(path.clone()));
            }
        }
        let mut folder_ids: BTreeMap<String, i64> = BTreeMap::new();
        for (folder, folder_note) in &folders {
            let rel: Vec<&str> = folder[prefix.len()..].split('/').collect();
            let depth = rel.len();
            let name = rel[depth - 1];
            let parent_path = rel[..depth - 1].join("/");
            let parent = if depth == 1 {
                group
            } else {
                folder_ids[&format!("{prefix}{parent_path}")]
            };
            let note = folder_note.as_ref().and_then(|p| notes.get(p));
            let kind = if depth == 1 { "product" } else { "feature" };
            let source = note.map_or_else(|| format!("{folder}/"), |n| n.path.clone());
            let candidates = note.map(|n| n.aliases.clone()).unwrap_or_default();
            let id = import_node(
                &tx,
                workspace,
                &mut log,
                Some(parent),
                kind,
                name,
                &candidates,
                &source,
                depth == 1,
            )?;
            if let Some(note) = note {
                apply_note(&tx, workspace, &mut log, id, kind, note)?;
            }
            folder_ids.insert(folder.clone(), id);
        }
        // Remaining notes become leaves.
        for (path, note) in notes.iter().filter(|(p, _)| p.starts_with(&prefix)) {
            if folders
                .values()
                .any(|n| n.as_deref() == Some(path.as_str()))
            {
                continue;
            }
            let rel: Vec<&str> = path[prefix.len()..].split('/').collect();
            let parent = if rel.len() == 1 {
                group
            } else {
                folder_ids[&format!("{prefix}{}", rel[..rel.len() - 1].join("/"))]
            };
            let name = rel[rel.len() - 1].trim_end_matches(".md");
            let id = import_node(
                &tx,
                workspace,
                &mut log,
                Some(parent),
                "feature",
                name,
                &note.aliases,
                path,
                false,
            )?;
            apply_note(&tx, workspace, &mut log, id, "feature", note)?;
        }
    }

    let changed = !log.created.is_empty()
        || !log.reparented.is_empty()
        || !log.linked.is_empty()
        || !log.alias_ids.is_empty()
        || log.summary.bodies_updated > 0;
    if changed {
        let payload = json!({
            "notes": log.summary.notes,
            "created_ids": log.created,
            "reparented": log.reparented.iter().map(|(id, old)| json!({"id": id, "old_parent_id": old})).collect::<Vec<_>>(),
            "reparented_ids": log.reparented.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            "linked_ids": log.linked,
            "alias_ids": log.alias_ids,
        });
        log.summary.tidy_id = Some(log_tidy(&tx, workspace, "import", None, &payload)?);
    }
    tx.execute(
        "INSERT INTO kb_import_runs(workspace_id,started_at,finished_at,summary_json) VALUES(?1,?2,?3,?4)",
        params![workspace, started, now(), log.summary.to_json().to_string()],
    )?;
    log.summary.run_id = tx.last_insert_rowid();
    tx.commit()?;
    Ok(log.summary)
}

/// True once an import run has finished for this workspace.
pub fn import_has_run(store: &Store, workspace: &str) -> Result<bool> {
    Ok(store.connect()?.query_row(
        "SELECT EXISTS(SELECT 1 FROM kb_import_runs WHERE workspace_id=?1 AND finished_at IS NOT NULL)",
        params![workspace],
        |r| r.get(0),
    )?)
}

/// The note body and source path of a node, if imported.
pub fn node_note(
    store: &Store,
    workspace: &str,
    id: i64,
) -> Result<(Option<String>, Option<String>)> {
    Ok(store.connect()?.query_row(
        "SELECT body_md,source_note_path FROM space_nodes WHERE id=?1 AND workspace_id=?2",
        params![id, workspace],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

fn undo_import(conn: &Connection, workspace: &str, p: &Value, ts: &str) -> Result<()> {
    for entry in p["reparented"].as_array().into_iter().flatten() {
        let id = entry["id"].as_i64().context("id")?;
        let old = entry["old_parent_id"].as_i64();
        let (name, _, _) = node_row(conn, workspace, id)?;
        ensure_name_free(conn, workspace, old, &name, id)?;
        conn.execute(
            "UPDATE space_nodes SET parent_id=?1 WHERE id=?2",
            params![old, id],
        )?;
    }
    let created = ids(p, "created_ids");
    for id in &created {
        // Anything the owner placed under an imported node stays reachable.
        let (_, parent, _) = node_row(conn, workspace, *id)?;
        let mut stmt = conn.prepare(
            "SELECT id,name FROM space_nodes WHERE parent_id=?1 AND archived_at IS NULL",
        )?;
        let kids = stmt
            .query_map(params![id], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        for (kid, name) in kids {
            if created.contains(&kid) {
                continue;
            }
            ensure_name_free(conn, workspace, parent, &name, kid)?;
            conn.execute(
                "UPDATE space_nodes SET parent_id=?1 WHERE id=?2",
                params![parent, kid],
            )?;
        }
    }
    for id in &created {
        conn.execute(
            "UPDATE space_nodes SET archived_at=?1 WHERE id=?2",
            params![ts, id],
        )?;
    }
    for id in ids(p, "linked_ids") {
        conn.execute(
            "UPDATE space_nodes SET source_note_path=NULL,source_digest=NULL,body_md=NULL,tags_json=NULL
             WHERE id=?1",
            params![id],
        )?;
    }
    for id in ids(p, "alias_ids") {
        conn.execute(
            "UPDATE space_aliases SET removed_at=?1 WHERE id=?2",
            params![ts, id],
        )?;
    }
    Ok(())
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
        store
            .connect()
            .unwrap()
            .execute("DELETE FROM space_nodes", [])
            .unwrap();
        assert_eq!(backfill_if_needed(&store, &ws, 90).unwrap(), 2);
        assert_eq!(backfill_if_needed(&store, &ws, 90).unwrap(), 0);
        assert_eq!(snapshot(&store, &ws).unwrap().nodes.len(), 2);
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

    fn tree(store: &Store, ws: &str) -> Vec<String> {
        let snap = snapshot(store, ws).unwrap();
        let mut v: Vec<String> = snap
            .nodes
            .iter()
            .map(|n| match n.parent_id.and_then(|p| snap.node(p)) {
                Some(p) => format!("{} > {}", p.name, n.name),
                None => n.name.clone(),
            })
            .collect();
        v.sort();
        v
    }

    #[test]
    fn repo_and_modules_make_product_and_feature() {
        let (store, ws) = setup();
        let meta = json!({"repo":"SweetNext","modules":["usermanagement","identity"]});
        assert_eq!(
            identity(&meta),
            (Some("SweetNext".into()), Some("usermanagement".into()))
        );
        ensure_nodes(&store, &ws, &meta).unwrap();
        assert_eq!(
            tree(&store, &ws),
            ["SweetNext", "SweetNext > usermanagement"]
        );
        let snap = snapshot(&store, &ws).unwrap();
        let r = resolve(&meta, &snap);
        assert_eq!(r.product_id, Some(find(&snap, "SweetNext")));
        assert_eq!(r.feature_id, Some(find(&snap, "usermanagement")));
    }

    #[test]
    fn explicit_product_wins_over_repo() {
        let (store, ws) = setup();
        ensure_nodes(
            &store,
            &ws,
            &json!({"repo":"SweetOne","product":"Sweet Forms"}),
        )
        .unwrap();
        assert_eq!(tree(&store, &ws), ["Sweet Forms"]);
    }

    #[test]
    fn project_is_a_fallback_before_repo() {
        let (store, ws) = setup();
        ensure_nodes(
            &store,
            &ws,
            &json!({"repo":"web-app","project":"SweetNext"}),
        )
        .unwrap();
        assert_eq!(tree(&store, &ws), ["SweetNext"]);
    }

    #[test]
    fn modules_equal_to_repo_or_too_long_are_skipped() {
        let meta = json!({"repo":"log-inbox","modules":["Log Inbox","log_inbox","mcp"]});
        assert_eq!(identity(&meta).1.as_deref(), Some("mcp"));
        let long = "x".repeat(61);
        let meta = json!({"repo":"r","modules":[long, "ok"], "product": " P  Q "});
        assert_eq!(identity(&meta), (Some("P Q".into()), Some("ok".into())));
    }

    #[test]
    fn backfill_pages_past_500_events() {
        let (store, ws) = setup();
        for i in 0..620 {
            ev(&store, json!({"repo": format!("repo{i}")}));
        }
        store
            .connect()
            .unwrap()
            .execute("DELETE FROM space_nodes", [])
            .unwrap();
        assert_eq!(backfill_if_needed(&store, &ws, 90).unwrap(), 620);
        assert_eq!(snapshot(&store, &ws).unwrap().nodes.len(), 620);
    }

    #[test]
    fn backfill_reruns_once_per_version() {
        let (store, ws) = setup();
        ev(&store, json!({"repo":"SweetNext"}));
        let wipe = || {
            store
                .connect()
                .unwrap()
                .execute("DELETE FROM space_nodes", [])
                .unwrap();
        };
        wipe();
        assert_eq!(backfill_versioned(&store, &ws, 90, 1).unwrap(), 1);
        wipe();
        assert_eq!(backfill_versioned(&store, &ws, 90, 1).unwrap(), 0);
        assert_eq!(backfill_versioned(&store, &ws, 90, 2).unwrap(), 1);
        wipe();
        assert_eq!(backfill_versioned(&store, &ws, 90, 2).unwrap(), 0);
        assert!(snapshot(&store, &ws).unwrap().nodes.is_empty());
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

    #[test]
    fn rename_leaves_an_alias_that_prevents_a_duplicate() {
        let (store, ws) = setup();
        ensure_nodes(&store, &ws, &json!({"product":"Forms"})).unwrap();
        let forms = find(&snapshot(&store, &ws).unwrap(), "Forms");
        let t = rename(&store, &ws, forms, "Sweet Forms").unwrap();
        assert!(
            ensure_nodes(&store, &ws, &json!({"product":"forms"}))
                .unwrap()
                .is_empty()
        );
        let snap = snapshot(&store, &ws).unwrap();
        assert_eq!(snap.nodes.len(), 1);
        let r = resolve(&json!({"product":"Forms"}), &snap);
        assert_eq!((r.product_id, r.via), (Some(forms), Via::Alias));
        undo(&store, t).unwrap();
        let snap = snapshot(&store, &ws).unwrap();
        assert!(snap.aliases.is_empty());
        assert_eq!(snap.node(forms).unwrap().name, "Forms");
    }

    #[test]
    fn name_collisions_are_plain_conflicts() {
        let (store, ws) = setup();
        ensure_nodes(&store, &ws, &json!({"product":"A","feature":"X"})).unwrap();
        ensure_nodes(&store, &ws, &json!({"product":"B","feature":"x"})).unwrap();
        ensure_nodes(&store, &ws, &json!({"product":"Beta"})).unwrap();
        let snap = snapshot(&store, &ws).unwrap();
        let (a, b) = (find(&snap, "A"), find(&snap, "B"));
        let err = rename(&store, &ws, b, "a").unwrap_err();
        assert_eq!(
            conflict_message(&err),
            Some("Another item here is already called a.")
        );
        assert!(!is_database_error(&err));
        let fx = snap
            .nodes
            .iter()
            .find(|n| n.parent_id == Some(b))
            .unwrap()
            .id;
        let err = move_node(&store, &ws, fx, Some(a)).unwrap_err();
        assert!(conflict_message(&err).unwrap().contains("already called"));
        // an archived name does not block a new one
        let beta = find(&snap, "Beta");
        let t = merge(&store, &ws, beta, a).unwrap();
        rename(&store, &ws, b, "Beta").unwrap();
        let err = undo(&store, t).unwrap_err();
        assert!(conflict_message(&err).is_some());
    }

    #[test]
    fn undo_out_of_order_is_rejected() {
        let (store, ws) = setup();
        ensure_nodes(&store, &ws, &json!({"product":"A"})).unwrap();
        ensure_nodes(&store, &ws, &json!({"product":"C"})).unwrap();
        let snap = snapshot(&store, &ws).unwrap();
        let (a, c) = (find(&snap, "A"), find(&snap, "C"));
        let first = rename(&store, &ws, a, "Alpha").unwrap();
        let second = rename(&store, &ws, a, "Alpha One").unwrap();
        let unrelated = rename(&store, &ws, c, "Gamma").unwrap();
        let err = undo(&store, first).unwrap_err();
        assert_eq!(conflict_message(&err), Some("Undo the newer change first."));
        undo(&store, unrelated).unwrap();
        undo(&store, second).unwrap();
        undo(&store, first).unwrap();
        assert_eq!(snapshot(&store, &ws).unwrap().node(a).unwrap().name, "A");
    }

    #[test]
    fn merge_combines_same_named_features_and_undoes() {
        let (store, ws) = setup();
        ensure_nodes(
            &store,
            &ws,
            &json!({"product":"Sweet Forms","feature":"Builder"}),
        )
        .unwrap();
        ensure_nodes(&store, &ws, &json!({"product":"Forms","feature":"builder"})).unwrap();
        ensure_nodes(&store, &ws, &json!({"product":"Forms","feature":"Export"})).unwrap();
        let snap = snapshot(&store, &ws).unwrap();
        let (target, source) = (find(&snap, "Sweet Forms"), find(&snap, "Forms"));
        let tidy = merge(&store, &ws, source, target).unwrap();
        let snap = snapshot(&store, &ws).unwrap();
        let features: Vec<_> = snap.nodes.iter().filter(|n| n.kind == "feature").collect();
        assert_eq!(features.len(), 2);
        assert!(features.iter().all(|n| n.parent_id == Some(target)));
        let r = resolve(&json!({"product":"Forms","feature":"Builder"}), &snap);
        assert_eq!(r.product_id, Some(target));
        assert!(r.feature_id.is_some());

        undo(&store, tidy).unwrap();
        let snap = snapshot(&store, &ws).unwrap();
        assert_eq!(snap.nodes.iter().filter(|n| n.kind == "feature").count(), 3);
        assert_eq!(
            snap.nodes
                .iter()
                .filter(|n| n.parent_id == Some(source))
                .count(),
            2
        );
    }

    #[test]
    fn dismissed_hints_stay_hidden() {
        let (store, ws) = setup();
        for p in ["Billing", "Bill", "Xbilling"] {
            ensure_nodes(&store, &ws, &json!({ "product": p })).unwrap();
        }
        let snap = snapshot(&store, &ws).unwrap();
        // "Xbilling" only contains "bill"; it is not a prefix match.
        assert_eq!(variant_hints(&snap).len(), 1);
        dismiss_hint(&store, &ws, find(&snap, "Bill"), find(&snap, "Billing")).unwrap();
        assert!(variant_hints(&snapshot(&store, &ws).unwrap()).is_empty());
    }

    fn fixture_vault() -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("log-inbox-vault-{}", Uuid::new_v4()));
        let forms = root.join("03 Products/Sweet Forms");
        std::fs::create_dir_all(forms.join("Scrive")).unwrap();
        std::fs::create_dir_all(forms.join("Signicat")).unwrap();
        std::fs::create_dir_all(root.join("03 Products/Sweet Next")).unwrap();
        std::fs::create_dir_all(root.join("02 Engineering/Platform")).unwrap();
        std::fs::create_dir_all(root.join(".obsidian")).unwrap();
        let w = |p: std::path::PathBuf, c: &str| std::fs::write(p, c).unwrap();
        w(
            forms.join("Sweet Forms.md"),
            "---\naliases: [Forms]\ntags: [product]\n---\n# Sweet Forms\nIndex.\n",
        );
        w(forms.join("Accessibility.md"), "Body A\n");
        w(
            forms.join("E-signing.md"),
            "---\naliases:\n  - esign\n---\nSign it\n",
        );
        w(forms.join("Scrive/Scrive.md"), "Scrive note\n");
        w(forms.join("Scrive/Webhooks.md"), "Hooks\n");
        w(forms.join("Signicat/Setup.md"), "Setup\n");
        w(
            root.join("03 Products/Sweet Next/Sweet Next.md"),
            "---\naliases: [SweetNext]\n---\nNext\n",
        );
        w(root.join("02 Engineering/Platform/Platform.md"), "Platform");
        w(root.join("02 Engineering/Platform/Deploys.md"), "Deploys");
        w(root.join(".obsidian/x.md"), "ignored");
        root
    }

    #[test]
    fn import_builds_tree_is_idempotent_and_adopts_event_nodes() {
        let (store, ws) = setup();
        ensure_nodes(
            &store,
            &ws,
            &json!({"product":"SweetNext","feature":"Billing"}),
        )
        .unwrap();
        let vault = fixture_vault();
        let s1 = import_vault(&store, &ws, &vault, &[]).unwrap();
        assert_eq!(s1.notes, 9);
        assert!(s1.tidy_id.is_some());
        let snap = snapshot(&store, &ws).unwrap();
        let kind_of = |n: &str| {
            snap.nodes
                .iter()
                .find(|x| x.name_norm == normalize(n))
                .unwrap()
        };
        let (products, eng) = (kind_of("Products"), kind_of("Engineering"));
        assert_eq!(
            (products.kind.as_str(), products.parent_id),
            ("group", None)
        );
        let forms = kind_of("Sweet Forms");
        assert_eq!(
            (forms.kind.as_str(), forms.parent_id),
            ("product", Some(products.id))
        );
        let scrive = kind_of("Scrive");
        assert_eq!(
            (scrive.kind.as_str(), scrive.parent_id),
            ("feature", Some(forms.id))
        );
        assert_eq!(kind_of("Webhooks").parent_id, Some(scrive.id));
        assert_eq!(kind_of("Platform").parent_id, Some(eng.id));
        assert_eq!(kind_of("Platform").kind, "product");
        assert!(snap.nodes.iter().all(|n| n.name != "x"));
        let (body, path) = node_note(&store, &ws, forms.id).unwrap();
        assert!(body.unwrap().starts_with("# Sweet Forms"));
        assert_eq!(
            path.as_deref(),
            Some("03 Products/Sweet Forms/Sweet Forms.md")
        );
        let (sb, _) = node_note(&store, &ws, kind_of("Scrive").id).unwrap();
        assert_eq!(sb.as_deref(), Some("Scrive note\n"));

        // The event node was adopted, not duplicated, and keeps its child.
        let nexts: Vec<_> = snap
            .nodes
            .iter()
            .filter(|n| squash(&n.name_norm) == "sweetnext")
            .collect();
        assert_eq!(nexts.len(), 1);
        assert_eq!(nexts[0].parent_id, Some(products.id));
        assert_eq!(kind_of("Billing").parent_id, Some(nexts[0].id));
        let r = resolve(&json!({"product":"SweetNext","feature":"Billing"}), &snap);
        assert_eq!(r.product_id, Some(nexts[0].id));
        let by_alias = resolve(&json!({"product":"Forms","feature":"esign"}), &snap);
        assert_eq!(by_alias.product_id, Some(forms.id));
        assert_eq!(by_alias.feature_id, Some(kind_of("E-signing").id));
        // Events resolve and ensure_nodes does not duplicate at any depth.
        assert!(
            ensure_nodes(
                &store,
                &ws,
                &json!({"product":"forms","feature":"Webhooks"})
            )
            .unwrap()
            .is_empty()
        );

        let count = snap.nodes.len();
        let s2 = import_vault(&store, &ws, &vault, &[]).unwrap();
        assert_eq!(
            (
                s2.nodes_created,
                s2.bodies_updated,
                s2.aliases_added,
                s2.tidy_id
            ),
            (0, 0, 0, None)
        );
        assert_eq!(snapshot(&store, &ws).unwrap().nodes.len(), count);
        assert!(import_has_run(&store, &ws).unwrap());

        std::fs::write(
            vault.join("03 Products/Sweet Forms/Accessibility.md"),
            "Changed",
        )
        .unwrap();
        let s3 = import_vault(&store, &ws, &vault, &[]).unwrap();
        assert_eq!((s3.bodies_updated, s3.nodes_created), (1, 0));
        let acc = find(&snapshot(&store, &ws).unwrap(), "Accessibility");
        assert_eq!(
            node_note(&store, &ws, acc).unwrap().0.as_deref(),
            Some("Changed")
        );
        let _ = std::fs::remove_dir_all(vault);
    }

    #[test]
    fn import_can_be_undone() {
        let (store, ws) = setup();
        ensure_nodes(&store, &ws, &json!({"product":"SweetNext"})).unwrap();
        let vault = fixture_vault();
        let s = import_vault(&store, &ws, &vault, &[]).unwrap();
        undo(&store, s.tidy_id.unwrap()).unwrap();
        let snap = snapshot(&store, &ws).unwrap();
        assert_eq!(snap.nodes.len(), 1);
        assert_eq!(snap.nodes[0].parent_id, None);
        assert!(snap.aliases.is_empty());
        let _ = std::fs::remove_dir_all(vault);
    }

    #[test]
    fn front_matter_is_split_off() {
        let (yaml, body) = split_front_matter("---\naliases: [A]\n---\nHi");
        assert_eq!((yaml, body), (Some("aliases: [A]\n"), "Hi"));
        assert_eq!(split_front_matter("no meta").0, None);
    }
}
