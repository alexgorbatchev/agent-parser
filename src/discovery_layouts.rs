use super::{
    Discovery, Harness, SessionSource, activity_time, bounded_line, modified_at, pi_header,
};
use crate::{
    Error, OpencodeDb,
    common::{first, s},
    parse_codex_rollout_path, read_agy_summaries,
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, BufRead, BufReader, Read},
    path::{Path, PathBuf},
};

pub(super) fn claude_source(path: &Path, parts: &[&str], modified_at: i64, found: &mut Discovery) {
    let Some(name) = parts.last().and_then(|name| name.strip_suffix(".jsonl")) else {
        return;
    };
    let is_agent = name.starts_with("agent-");
    let mut source = SessionSource::new(Harness::ClaudeCode, name, path, modified_at);
    match parts {
        [_, _] => source.subagent = is_agent,
        [_, parent, "subagents", .., _] if is_agent => {
            source.subagent = true;
            source.parent_session_id = (*parent).into();
            if let Err(error) = mark_claude_fork(&mut source, parts.len() - 2) {
                found.report(path, error);
            }
        }
        _ => return,
    }
    if let Ok(file) = File::open(path) {
        for line in BufReader::new(file.take(32 << 10))
            .lines()
            .take(50)
            .map_while(Result::ok)
        {
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if source.subagent && source.parent_session_id.is_empty() {
                source.parent_session_id = s(&v, "sessionId").into();
            }
            if s(&v, "type") == "fork-context-ref" {
                source.is_fork = true;
                source.parent_session_id = s(&v, "parentSessionId").into();
            }
            if !s(&v, "cwd").is_empty() {
                source.cwd = s(&v, "cwd").into();
                source.git_branch = s(&v, "gitBranch").into();
                break;
            }
        }
    }
    found.sources.push(source);
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ClaudeFork {
    is_fork: bool,
    tool_use_id: String,
    parent_agent_id: String,
}

fn mark_claude_fork(source: &mut SessionSource, parent_levels: usize) -> Result<(), Error> {
    let meta: ClaudeFork = serde_json::from_reader(BufReader::new(File::open(
        source.path.with_extension("meta.json"),
    )?))?;
    source.is_fork = meta.is_fork;
    if !meta.is_fork {
        return Ok(());
    }
    if meta.tool_use_id.is_empty() {
        return Err(Error::Invalid(
            "the fork names no spawning tool call".into(),
        ));
    }
    let session_dir = source
        .path
        .ancestors()
        .nth(parent_levels)
        .ok_or_else(|| Error::Invalid("missing Claude parent session directory".into()))?;
    let parent = if meta.parent_agent_id.is_empty() {
        session_dir.with_file_name(format!("{}.jsonl", source.parent_session_id))
    } else {
        if meta.parent_agent_id.contains(['/', '\\']) {
            return Err(Error::Invalid("invalid Claude parent agent ID".into()));
        }
        let name = format!("agent-{}.jsonl", meta.parent_agent_id);
        let alongside = source.path.with_file_name(&name);
        if alongside.is_file() {
            alongside
        } else {
            session_dir.join("subagents").join(name)
        }
    };
    source.forked_at = Some(claude_tool_time(&parent, &meta.tool_use_id)?);
    Ok(())
}

fn claude_tool_time(path: &Path, id: &str) -> Result<i64, Error> {
    let mut reader = BufReader::new(File::open(path)?);
    let mut line = Vec::new();
    let id_json = serde_json::to_string(id)?;
    while bounded_line(&mut reader, &mut line)? {
        if !line
            .windows(id_json.len())
            .any(|window| window == id_json.as_bytes())
        {
            continue;
        }
        let raw: Value = serde_json::from_slice(&line)?;
        let contains_call = raw["message"]["content"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|part| s(part, "id") == id && s(part, "type") == "tool_use");
        if contains_call {
            return activity_time(&raw["timestamp"])?
                .ok_or_else(|| Error::Invalid("spawning tool call has no timestamp".into()));
        }
    }
    Err(Error::Invalid(format!(
        "spawning tool call {id} was not found in {}",
        path.display()
    )))
}

pub(super) fn codex_source(
    path: &Path,
    parts: &[&str],
    modified_at: i64,
    found: &mut Discovery,
    archived: bool,
) {
    let compressed = path.extension().is_some_and(|e| e == "zst");
    if compressed
        && path
            .with_extension("")
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() > 0)
    {
        return;
    }
    let fallback = parts
        .last()
        .and_then(|name| parse_codex_rollout_path(name).ok())
        .map(|rollout| rollout.session_id);
    codex_file(path, modified_at, found, archived, fallback);
}

pub(super) fn codex_file(
    path: &Path,
    modified_at: i64,
    found: &mut Discovery,
    archived: bool,
    fallback: Option<String>,
) {
    let mut source = SessionSource::new(Harness::Codex, "", path, modified_at);
    source.archived = archived;
    let read = || -> Result<Option<Value>, Error> {
        let mut reader = super::open_transcript(path)?;
        let mut line = Vec::new();
        if !bounded_line(&mut reader, &mut line)? {
            return Ok(None);
        }
        Ok(Some(serde_json::from_slice(&line)?))
    };
    match read() {
        Ok(Some(v)) if matches!(s(&v, "type"), "session_meta" | "session.start") => {
            let p = &v["payload"];
            source.session_id = first(p, &["id", "session_id"]).into();
            source.cwd = s(p, "cwd").into();
            source.git_branch = s(&p["git"], "branch").into();
            let child = &p["source"]["subagent"];
            let parent = s(&child["thread_spawn"], "parent_thread_id");
            let fork = s(p, "forked_from_id");
            source.is_fork = !fork.is_empty();
            source.subagent = !child.is_null() || !s(p, "parent_thread_id").is_empty();
            source.parent_session_id = if !parent.is_empty() {
                parent
            } else {
                first(p, &["parent_thread_id", "forked_from_id"])
            }
            .into();
        }
        Ok(None)
            if path.extension().is_some_and(|ext| ext == "jsonl")
                && path.with_extension("jsonl.zst").is_file() =>
        {
            return;
        }
        Err(e) => found.report(path, e),
        _ => {}
    }
    if source.session_id.is_empty() {
        let Some(id) = fallback else { return };
        source.session_id = id;
    }
    found.sources.push(source);
}

pub(super) fn pi_source(path: &Path, parts: &[&str], modified_at: i64, found: &mut Discovery) {
    let (parent, name, fork, subagent) = match parts {
        [name] | [_, name] => (None, Some(*name), false, false),
        [_, parent, "forks", name] => (Some(*parent), Some(*name), true, false),
        [_, parent, _, run, "session.jsonl"] if run.starts_with("run-") => {
            (Some(*parent), None, false, true)
        }
        _ => return,
    };
    let mut source = SessionSource::new(Harness::Pi, "", path, modified_at);
    source.is_fork = fork;
    source.subagent = subagent;
    if let Some(parent) = parent {
        let Some(parent) = pi_name_id(parent) else {
            return;
        };
        source.parent_session_id = parent.into();
    }
    if let Some(name) = name {
        source.session_id = pi_name_id(name).unwrap_or_default().into();
    }
    match pi_header(path) {
        Ok(header) => {
            source.session_id = s(&header, "id").into();
            source.cwd = s(&header, "cwd").into();
            let parent = s(&header, "parentSession");
            if !parent.is_empty() && !subagent {
                source.is_fork = true;
                if source.parent_session_id.is_empty() {
                    let name = parent.rsplit(['/', '\\']).next().unwrap_or_default();
                    source.parent_session_id = pi_name_id(name)
                        .unwrap_or_else(|| name.strip_suffix(".jsonl").unwrap_or(name))
                        .into();
                }
            }
            if source.is_fork {
                match activity_time(&header["timestamp"]) {
                    Ok(Some(at)) => source.forked_at = Some(at),
                    Ok(None) => found.report(path, "Pi fork has no session header timestamp"),
                    Err(error) => found.report(path, error),
                }
            }
        }
        Err(e) => {
            if fork || subagent || path.metadata().is_ok_and(|m| m.len() > 0) {
                found.report(path, e);
            }
            if source.session_id.is_empty() {
                return;
            }
        }
    }
    found.sources.push(source);
}

fn pi_name_id(name: &str) -> Option<&str> {
    let name = name.strip_suffix(".jsonl").unwrap_or(name);
    let (_, id) = name.split_once('_')?;
    (!id.is_empty()).then_some(id)
}

pub(super) fn opencode_paths(
    explicit: Option<PathBuf>,
    native: Option<PathBuf>,
    data: &Path,
    found: &mut Discovery,
) -> Vec<PathBuf> {
    if let Some(path) = explicit {
        return path.is_file().then_some(path).into_iter().collect();
    }
    if let Some(path) = native {
        if path.as_os_str() == ":memory:" {
            return vec![];
        }
        let path = data.join(path);
        return path.is_file().then_some(path).into_iter().collect();
    }
    entries(data, found)
        .into_iter()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| {
                    name == "opencode.db" || (name.starts_with("opencode") && name.ends_with(".db"))
                })
                && path.is_file()
        })
        .collect()
}

pub(super) fn opencode_sources(path: &Path, found: &mut Discovery) {
    match OpencodeDb::open(path).and_then(|database| database.get_sessions()) {
        Ok(sessions) => found.sources.extend(sessions.into_iter().map(|session| {
            let mut source =
                SessionSource::new(Harness::Opencode, &session.id, path, session.time_updated);
            source.parent_session_id = session.parent_id.unwrap_or_default();
            source.cwd = session.directory.into();
            source.subagent = session.is_subagent;
            source.archived = session.is_archived;
            source
        })),
        Err(error) => found.report(path, error),
    }
}

pub(super) fn agy_sources(root: &Path, is_canceled: &dyn Fn() -> bool, found: &mut Discovery) {
    let resolved = match fs::canonicalize(root) {
        Ok(path) => path,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return,
        Err(error) => {
            found.report(root, error);
            return;
        }
    };
    let conversations = entries(&resolved, found);
    let base = resolved.parent().unwrap_or(&resolved);
    let db = base.join("conversation_summaries.db");
    let summaries = if db.is_file() {
        read_agy_summaries(&db).unwrap_or_else(|e| {
            found.report(&db, e);
            HashMap::new()
        })
    } else {
        HashMap::new()
    };
    let mut parents = HashMap::<String, String>::new();
    let metadata =
        super::history::optional_json(&base.join("cache/conversation_metadata.json"), found);
    let last = super::history::optional_json(&base.join("cache/last_conversations.json"), found);
    let recent: HashMap<_, _> = last
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(cwd, id)| Some((id.as_str()?, cwd)))
        .collect();
    for entry in conversations
        .iter()
        .take_while(|_| !is_canceled())
        .filter(|entry| is_directory(entry))
    {
        let subagents = entry.path().join(".system_generated/subagents");
        let Ok(children) = fs::read_dir(subagents) else {
            continue;
        };
        let parent = entry.file_name();
        for child in children.flatten().filter(|child| !is_directory(child)) {
            if let Some(id) = child
                .file_name()
                .to_str()
                .and_then(|name| name.strip_suffix(".json"))
                .filter(|id| !id.is_empty())
                && let Some(parent) = parent.to_str()
            {
                parents.insert(id.into(), parent.into());
            }
        }
    }
    for entry in conversations
        .into_iter()
        .take_while(|_| !is_canceled())
        .filter(is_directory)
    {
        let id = entry.file_name();
        let Some(id) = id.to_str() else { continue };
        let logs = root.join(id).join(".system_generated/logs");
        // Prefer the full log among equally usable copies. An empty full
        // log is sometimes created before the transcript is written.
        let Some((path, meta)) = ["transcript_full.jsonl", "transcript.jsonl"]
            .into_iter()
            .filter_map(|name| {
                let path = logs.join(name);
                fs::metadata(&path)
                    .ok()
                    .filter(|meta| meta.is_file())
                    .map(|meta| (path, meta))
            })
            .min_by_key(|(_, meta)| meta.len() == 0)
        else {
            continue;
        };
        let mut source = SessionSource::new(Harness::Agy, id, &path, modified_at(&meta));
        let summary = summaries.get(id);
        source.archived = summary.is_some_and(|v| v.archived);
        let cached = crate::agy_metadata::workspace_paths(
            metadata["conversations"][id]["summary"]["WorkspaceURIs"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(str::to_owned)),
        );
        source.cwd = recent
            .get(id)
            .map(PathBuf::from)
            .or_else(|| summary.and_then(|v| workspace(&v.workspace_paths)))
            .or_else(|| workspace(&cached))
            .unwrap_or_default();
        if source.cwd.as_os_str().is_empty() {
            let dir = base.join("conversations");
            if dir.join(format!("{id}.meta")).is_file() || dir.join(format!("{id}.db")).is_file() {
                match crate::read_agy_conversation_workspaces(&dir, id) {
                    Ok(paths) => source.cwd = workspace(&paths).unwrap_or_default(),
                    Err(e) => found.report(&dir, e),
                }
            }
        }
        if let Some(parent) = summary
            .map(|v| &v.parent_conversation_id)
            .filter(|id| !id.is_empty())
            .or_else(|| parents.get(id))
        {
            source.parent_session_id = parent.clone();
            source.subagent = true;
        }
        found.sources.push(source);
    }
}

fn is_directory(entry: &fs::DirEntry) -> bool {
    entry.file_type().is_ok_and(|kind| kind.is_dir())
}

fn entries(path: &Path, found: &mut Discovery) -> Vec<fs::DirEntry> {
    match fs::read_dir(path) {
        Ok(entries) => entries
            .filter_map(|entry| match entry {
                Ok(entry) => Some(entry),
                Err(error) => {
                    found.report(path, error);
                    None
                }
            })
            .collect(),
        Err(error) => {
            if error.kind() != io::ErrorKind::NotFound {
                found.report(path, error);
            }
            vec![]
        }
    }
}

fn workspace(paths: &[PathBuf]) -> Option<PathBuf> {
    paths
        .iter()
        .find(|path| path.as_path() != Path::new("/tmp"))
        .or_else(|| paths.first())
        .cloned()
}
