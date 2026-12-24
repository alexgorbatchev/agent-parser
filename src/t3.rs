//! T3 Code's local SQLite projections. The event journal and search tables
//! contain additional copies of the conversation and are not transcript inputs.
use crate::{
    Discovery, Error, EventData, Harness, NativeSession, ParsedEvent, RecordId, SessionSource,
    TokenUsage,
    common::{event, opt, record, s},
    discovery::root_identity,
    history::Events,
    record::{attach, digest, editable},
    sqlite::open_read_only,
};
use rusqlite::{Connection, OptionalExtension, Row};
use serde_json::Value;
use std::{collections::HashSet, path::Path};

#[path = "t3_items.rs"]
mod items;
#[path = "t3_links.rs"]
mod links;

const THREADS: &str = "orchestration_v2_projection_threads";
const ITEMS: &str = "orchestration_v2_projection_turn_items";
const MESSAGES: &str = "orchestration_v2_projection_messages";
const LEGACY: &str = "projection_threads";
const OLD_MESSAGES: &str = "projection_thread_messages";
pub(crate) const PROFILES: [&str; 2] = ["userdata", "dev"];

fn payload(row: &Row<'_>, column: usize) -> Result<Value, Error> {
    let bytes = row
        .get_ref(column)?
        .as_bytes()
        .map_err(|_| Error::Invalid("expected a T3 JSON payload".into()))?;
    record(bytes)
}

fn time(raw: &str) -> Result<i64, Error> {
    chrono::DateTime::parse_from_rfc3339(raw)
        .map(|t| t.timestamp_millis())
        .map_err(|_| Error::Invalid("invalid T3 timestamp".into()))
}

pub(crate) fn discover(
    base: &Path,
    allowed: impl Fn(&Path, &mut Discovery) -> bool,
    canceled: &dyn Fn() -> bool,
    found: &mut Discovery,
) {
    let mut loaded = HashSet::new();
    for dir in PROFILES {
        // T3 snapshots the legacy database into statev2 and leaves the original
        // behind for rollback. Do not rediscover stale or deleted threads there.
        for file in ["statev2.sqlite", "state.sqlite"] {
            if canceled() {
                return;
            }
            let path = base.join(dir).join(file);
            if allowed(&path, found) && path.is_file() {
                let identity = root_identity(&path);
                if loaded.contains(&identity) {
                    break;
                }
                let start = found.sources.len();
                match sessions(&path, canceled, found) {
                    Ok(()) => {
                        loaded.insert(identity);
                        break;
                    }
                    Err(e) => {
                        found.sources.truncate(start);
                        found.report(&path, e);
                    }
                }
            }
        }
    }
}

pub(crate) fn sessions(
    path: &Path,
    canceled: &dyn Fn() -> bool,
    found: &mut Discovery,
) -> Result<(), Error> {
    let mut db = open_read_only(path)?;
    let tx = db.transaction()?;
    let modern = tx.table_exists(None, THREADS)?;
    let legacy = tx.table_exists(None, LEGACY)?;
    if !modern && !legacy {
        return Err(Error::Invalid("missing T3 thread projections".into()));
    }
    if modern && !tx.table_exists(None, ITEMS)? && !tx.table_exists(None, MESSAGES)? {
        return Err(Error::Invalid("missing T3 transcript projections".into()));
    }
    let projects = tx.table_exists(None, "projection_projects")?;
    let (root, join) = if projects {
        (
            "p.workspace_root",
            "LEFT JOIN projection_projects p ON p.project_id=t.project_id",
        )
    } else {
        ("NULL", "")
    };
    for (table, enabled) in [(THREADS, modern), (LEGACY, legacy)] {
        if !enabled || canceled() {
            continue;
        }
        let fields = if table == THREADS {
            "t.archived_at, t.payload_json, NULL, NULL".to_owned()
        } else {
            let archived = if tx.column_exists(None, LEGACY, "archived_at")? {
                "t.archived_at"
            } else {
                "NULL"
            };
            format!("{archived}, NULL, t.worktree_path, t.branch")
        };
        let exclude = if table == LEGACY && modern {
            "AND NOT EXISTS (SELECT 1 FROM orchestration_v2_projection_threads v
                             WHERE v.thread_id=t.thread_id)"
        } else {
            ""
        };
        let query = format!(
            "SELECT t.thread_id, t.updated_at, {root}, {fields}
             FROM {table} t {join} WHERE t.deleted_at IS NULL {exclude}"
        );
        let mut stmt = tx.prepare(&query)?;
        let mut rows = stmt.query([])?;
        while !canceled()
            && let Some(row) = rows.next()?
        {
            match source(path, row) {
                Ok(source) => found.sources.push(source),
                Err(e) => found.report(path, e),
            }
        }
    }
    tx.commit()?;
    Ok(())
}

fn source(path: &Path, row: &Row<'_>) -> Result<SessionSource, Error> {
    let id: String = row.get(0)?;
    let mut src = SessionSource::new(Harness::T3Code, &id, path, time(&row.get::<_, String>(1)?)?);
    let root: Option<String> = row.get(2)?;
    src.archived = row.get::<_, Option<String>>(3)?.is_some();
    let worktree = if let Some(body) = row.get::<_, Option<String>>(4)? {
        let v = record(body.as_bytes())?;
        let lineage = &v["lineage"];
        let relation = s(lineage, "relationshipToParent");
        src.is_fork = relation == "fork" || !v["forkedFrom"].is_null();
        src.subagent = relation == "subagent" || v["delegatedFrom"].is_object();
        src.parent_session_id = [
            s(lineage, "parentThreadId"),
            s(&v["forkedFrom"], "threadId"),
            s(&v["delegatedFrom"], "threadId"),
        ]
        .into_iter()
        .find(|id| !id.is_empty())
        .unwrap_or_default()
        .into();
        src.git_branch = s(&v, "branch").into();
        opt(s(&v, "worktreePath"))
    } else {
        src.git_branch = row.get::<_, Option<String>>(6)?.unwrap_or_default();
        row.get::<_, Option<String>>(5)?.filter(|p| !p.is_empty())
    };
    src.cwd = worktree.or(root).unwrap_or_default().into();
    Ok(src)
}

type Visitor<'a> = dyn FnMut(ParsedEvent) -> bool + 'a;

pub(crate) fn visit(src: &SessionSource, visit: &mut Visitor<'_>) -> Result<(), Error> {
    let mut db = open_read_only(&src.path)?;
    let tx = db.transaction()?;
    let id = src.session_id.as_str();
    for table in [THREADS, LEGACY] {
        if !tx.table_exists(None, table)? {
            continue;
        }
        let query = format!("SELECT title,created_at,deleted_at FROM {table} WHERE thread_id=?");
        let header = tx
            .query_row(&query, [id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            })
            .optional()?;
        let Some((title, created, deleted)) = header else {
            continue;
        };
        if deleted.is_some() {
            break;
        }
        if !visit(event(
            "run_started",
            time(&created)?,
            "",
            "",
            EventData {
                title: opt(&title),
                ..Default::default()
            },
        )) {
            return Ok(());
        }
        if table == LEGACY {
            legacy_messages(&tx, id, None, visit)?;
        } else {
            transcript(&tx, id, visit)?;
        }
        return Ok(());
    }
    Err(Error::Invalid("T3 thread is missing or deleted".into()))
}

fn legacy_messages(
    db: &Connection,
    id: &str,
    link: Option<&NativeSession>,
    visit: &mut Visitor<'_>,
) -> Result<bool, Error> {
    let attachments = if db.column_exists(None, OLD_MESSAGES, "attachments_json")? {
        "attachments_json"
    } else {
        "NULL"
    };
    let mut stmt = db.prepare(&format!(
        "SELECT message_id,role,text,created_at,{attachments}
         FROM projection_thread_messages WHERE thread_id=? ORDER BY created_at,message_id"
    ))?;
    let mut rows = stmt.query([id])?;
    while let Some(row) = rows.next()? {
        let record = RecordId {
            id: format!("message:{}", row.get::<_, String>(0)?),
            revision: Some(digest(row.get::<_, String>(2)?.as_bytes())),
            updated_at: None,
        };
        let attachments = row
            .get::<_, Option<String>>(4)?
            .map(|json| serde_json::from_str(&json))
            .transpose()?
            .unwrap_or(Value::Null);
        if !items::message(
            &row.get::<_, String>(0)?,
            &row.get::<_, String>(1)?,
            &row.get::<_, String>(2)?,
            time(&row.get::<_, String>(3)?)?,
            &attachments,
        )
        .into_iter()
        .map(|event| links::attach(event, link))
        .all(|event| visit(attach(event, &record)))
        {
            return Ok(false);
        }
    }
    Ok(true)
}

fn transcript(db: &Connection, id: &str, visit: &mut Visitor<'_>) -> Result<(), Error> {
    // A lazy migration initially copies just the first and last messages.
    // Until import completes, replay the original rows, then any new items.
    let links = links::read(db, id)?;
    let only = links.resolve("", None);
    let pending = db.table_exists(None, "orchestration_v2_legacy_imports")?
        && db.query_row(
            "SELECT EXISTS(SELECT 1 FROM orchestration_v2_legacy_imports
             WHERE thread_id=? AND transcript_imported_at IS NULL)",
            [id],
            |r| r.get::<_, bool>(0),
        )?;
    if pending && !legacy_messages(db, id, only.as_ref(), visit)? {
        return Ok(());
    }
    let has_items = db.table_exists(None, ITEMS)?;
    let has_messages = db.table_exists(None, MESSAGES)?;
    if has_items
        && db.query_row(
            "SELECT EXISTS(SELECT 1 FROM orchestration_v2_projection_turn_items WHERE thread_id=?)",
            [id],
            |r| r.get::<_, bool>(0),
        )?
    {
        let (model, join) = if db.table_exists(None, "orchestration_v2_projection_runs")? {
            (
                "json_extract(r.payload_json,'$.modelSelection.model')",
                "LEFT JOIN orchestration_v2_projection_runs r ON i.run_id=r.run_id AND i.thread_id=r.thread_id",
            )
        } else {
            ("NULL", "")
        };
        let has_provider_thread = !join.is_empty()
            && db.column_exists(
                None,
                "orchestration_v2_projection_runs",
                "provider_thread_id",
            )?;
        let provider_thread = if has_provider_thread {
            "r.provider_thread_id"
        } else {
            "NULL"
        };
        let run = if has_provider_thread {
            "r.run_id"
        } else {
            "NULL"
        };
        let mut stmt = db.prepare(&format!(
            "SELECT i.payload_json,{model},{provider_thread},{run} FROM orchestration_v2_projection_turn_items i {join}
             WHERE i.thread_id=? AND (NOT ? OR i.turn_item_id NOT GLOB 'migration:v1:turn-item:*')
             ORDER BY i.ordinal,i.turn_item_id"
        ))?;
        let mut rows = stmt.query((id, pending))?;
        while let Some(row) = rows.next()? {
            let item = payload(row, 0)?;
            let run: Option<String> = row.get(2)?;
            // A run that never got a provider thread is known to have none.
            let run = run.or_else(|| row.get::<_, Option<String>>(3).ok()?.map(|_| String::new()));
            let link = links.resolve(s(&item, "providerThreadId"), run.as_deref());
            let record = editable(
                format!("item:{}", s(&item, "id")),
                &item,
                time(s(&item, "updatedAt")).ok(),
            );
            if !items::decode(&item, row.get(1)?)?
                .into_iter()
                .map(|event| links::attach(event, link.as_ref()))
                .all(|event| visit(attach(event, &record)))
            {
                return Ok(());
            }
        }
    } else if !pending && has_messages {
        let mut stmt = db.prepare(
            "SELECT message_id,role,created_at,payload_json FROM orchestration_v2_projection_messages
             WHERE thread_id=? ORDER BY created_at,message_id"
        )?;
        let mut rows = stmt.query([id])?;
        while let Some(row) = rows.next()? {
            let v = payload(row, 3)?;
            let record = editable(format!("message:{}", row.get::<_, String>(0)?), &v, None);
            if !items::message(
                &row.get::<_, String>(0)?,
                &row.get::<_, String>(1)?,
                s(&v, "text"),
                time(&row.get::<_, String>(2)?)?,
                &v["attachments"],
            )
            .into_iter()
            .map(|event| links::attach(event, only.as_ref()))
            .all(|event| visit(attach(event, &record)))
            {
                return Ok(());
            }
        }
    } else if !has_items && !pending {
        return Err(Error::Invalid("missing T3 transcript projections".into()));
    }
    usage(db, id, &links, visit)
}

fn usage(
    db: &Connection,
    id: &str,
    links: &links::Links,
    visit: &mut Visitor<'_>,
) -> Result<(), Error> {
    if !db.table_exists(None, "orchestration_v2_projection_provider_turns")? {
        return Ok(());
    }
    let mut stmt = db.prepare(
        "SELECT payload_json,provider_turn_id FROM orchestration_v2_projection_provider_turns
         WHERE thread_id=? ORDER BY ordinal,provider_turn_id",
    )?;
    let mut rows = stmt.query([id])?;
    while let Some(row) = rows.next()? {
        let v = payload(row, 0)?;
        // tokenUsage is a context gauge. Only turnTokenUsage counts model work.
        let u = &v["turnTokenUsage"];
        let record = editable(format!("turn:{}", row.get::<_, String>(1)?), u, None);
        if !u.is_object() || u["localCommand"] == true || u["usageStatus"] == "unavailable" {
            continue;
        }
        let mut out = Events::new(
            v.get("completedAt")
                .filter(|t| !t.is_null())
                .unwrap_or(&v["startedAt"]),
            s(&v, "model"),
        )?;
        let count = |field: &str| match u.get(field) {
            None if u["usageStatus"] != "complete"
                || !matches!(field, "inputTokens" | "outputTokens") =>
            {
                Ok(0)
            }
            value => value
                .and_then(Value::as_i64)
                .filter(|n| *n >= 0)
                .ok_or_else(|| Error::Invalid(format!("invalid T3 {field}"))),
        };
        let input = count("inputTokens")?;
        let output = count("outputTokens")?;
        out.emit(
            "usage",
            EventData {
                usage: Some(TokenUsage {
                    input,
                    output,
                    cache_read: count("cachedInputTokens")?,
                    cache_write: count("cacheCreationTokens")?,
                    reasoning: count("reasoningTokens")?,
                    total: input
                        .checked_add(output)
                        .ok_or_else(|| Error::Invalid("T3 token total overflow".into()))?,
                }),
                native: Some(u.clone()),
                ..Default::default()
            },
        );
        let link = links.resolve(s(&v, "providerThreadId"), None);
        if !out
            .events
            .into_iter()
            .map(|event| links::attach(event, link.as_ref()))
            .all(|event| visit(attach(event, &record)))
        {
            break;
        }
    }
    Ok(())
}
