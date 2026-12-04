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
}
