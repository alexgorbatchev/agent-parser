//! The native session behind each provider thread, as T3 recorded it. Never inferred from text.
use crate::{Error, Harness, NativeSession, ParsedEvent, common::s};
use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

const PROVIDER_THREADS: &str = "orchestration_v2_projection_provider_threads";
const SUBAGENTS: &str = "orchestration_v2_projection_subagents";
const RUNS: &str = "orchestration_v2_projection_runs";
// Subagents nest a few levels at most. The bound stops a damaged database from looping.
const MAX_DEPTH: usize = 16;

/// Provider threads by ID. One without a usable reference has no session.
#[derive(Default)]
pub(super) struct Links(HashMap<String, Option<NativeSession>>);

impl Links {
    /// The session behind a row. T3 files a subagent call under the child's provider thread, which
    /// is not this thread's, so the provider thread of the run that made the call decides. The run's
    /// is empty when it never got one.
    pub fn resolve(&self, provider_thread: &str, run: Option<&str>) -> Option<NativeSession> {
        let own = self.0.get(provider_thread);
        if let Some(session) = own.or_else(|| self.0.get(run?)) {
            return session.clone();
        }
        if !provider_thread.is_empty() || run.is_some() {
            return None;
        }
        self.only()
    }
    /// The session of a thread that used exactly one provider session, and nothing unidentified.
    fn only(&self) -> Option<NativeSession> {
        let sessions: HashSet<_> = self.0.values().collect();
        match sessions.into_iter().collect::<Vec<_>>()[..] {
            [session] => session.clone(),
            _ => None,
        }
    }
}

pub(super) fn read(db: &Connection, thread: &str) -> Result<Links, Error> {
    if !db.table_exists(None, PROVIDER_THREADS)? {
        return Ok(Links::default());
    }
    // A provider's built-in subagent gets a child thread but no provider thread, because it ran
    // inside its parent's session. Children that T3 started have provider threads of their own.
    let has_subagents = db.table_exists(None, SUBAGENTS)? && db.table_exists(None, RUNS)?;
    let mut thread = thread.to_owned();
    for _ in 0..MAX_DEPTH {
        let links = select(db, "thread_id=?", &thread)?;
        if !links.0.is_empty() || !has_subagents {
            return Ok(links);
        }
        let parent = db
            .query_row(
                "SELECT s.thread_id,r.provider_thread_id
                 FROM orchestration_v2_projection_subagents s
                 LEFT JOIN orchestration_v2_projection_runs r ON r.run_id=s.run_id
                 WHERE s.child_thread_id=? AND s.origin='provider_native'",
                [&thread],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
            )
            .optional()?;
        let Some((parent, provider_thread)) = parent else {
            return Ok(links);
        };
        if let Some(provider_thread) = provider_thread {
            return select(db, "provider_thread_id=?", &provider_thread);
        }
        thread = parent;
    }
    Ok(Links::default())
}

fn select(db: &Connection, condition: &str, thread: &str) -> Result<Links, Error> {
    let mut stmt = db.prepare(&format!(
        "SELECT provider_thread_id,payload_json FROM {PROVIDER_THREADS} WHERE {condition}"
    ))?;
    let mut rows = stmt.query([thread])?;
    let mut links = HashMap::new();
    while let Some(row) = rows.next()? {
        let session = session(&super::payload(row, 1)?["nativeThreadRef"]);
        links.insert(row.get(0)?, session);
    }
    Ok(Links(links))
}

fn session(reference: &Value) -> Option<NativeSession> {
    // Weaker references may name something other than the session.
    if s(reference, "strength") != "strong" {
        return None;
    }
    let id = s(reference, "nativeId");
    let (harness, id) = match s(reference, "driver") {
        "claudeAgent" => (Harness::ClaudeCode, id),
        "codex" => (Harness::Codex, id),
        "opencode" => (Harness::Opencode, id),
        "antigravity" => (Harness::Agy, id),
        "cursor" => (Harness::Cursor, id),
        "grok" => (Harness::Grok, id),
        "muse" => (Harness::Muse, id),
        // Pi is resumed by transcript path: <time>_<session ID>.jsonl.
        "pi" => {
            let name = id.rsplit(['/', '\\']).next()?.strip_suffix(".jsonl")?;
            (Harness::Pi, name.split_once('_')?.1)
        }
        _ => return None,
    };
    (!id.is_empty()).then(|| NativeSession {
        harness,
        session_id: id.into(),
    })
}

/// Whether a provider's own transcript records this kind of event too. Approvals and notices are
/// T3's, and so are some errors, which would be lost if a consumer left them out.
fn is_shared(event: &ParsedEvent) -> bool {
    !matches!(
        event.event_type.as_str(),
        "run_started" | "system_notice" | "error"
    ) && event.data.tool_name.as_deref() != Some("approval_request")
}

pub(super) fn attach(mut event: ParsedEvent, session: Option<&NativeSession>) -> ParsedEvent {
    if is_shared(&event) {
        event.data.native_session = session.cloned();
    }
    event
}
