use super::{Discovery, Harness, SessionSource, bounded_line, open_transcript, walk};
use crate::{
    Error,
    common::{record, s},
    history::text,
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{BufReader, Read},
    path::{Path, PathBuf},
};

pub(super) fn cursor(root: &Path, canceled: &dyn Fn() -> bool, found: &mut Discovery) {
    walk(
        root,
        5,
        &[".jsonl"],
        canceled,
        found,
        |path, parts, mtime, found| {
            let parent = match parts {
                [_, "agent-transcripts", _] | [_, "agent-transcripts", _, _] => "",
                [_, "agent-transcripts", parent, "subagents", _] => parent,
                _ => return,
            };
            let Some(id) = path.file_stem().and_then(|v| v.to_str()) else {
                return;
            };
            let mut source = SessionSource::new(Harness::Cursor, id, path, mtime);
            source.subagent = !parent.is_empty();
            source.parent_session_id = parent.into();
            found.sources.push(source);
        },
    );
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Workspace {
    cwd: Option<PathBuf>,
    branch: Option<String>,
}

pub(super) fn copilot(root: &Path, canceled: &dyn Fn() -> bool, found: &mut Discovery) {
    walk(
        root,
        2,
        &["workspace.yaml", "events.jsonl"],
        canceled,
        found,
        |path, parts, mtime, found| {
            let [id, file @ ("workspace.yaml" | "events.jsonl")] = parts else {
                return;
            };
            let events = path.with_file_name("events.jsonl");
            let yaml = path.with_file_name("workspace.yaml");
            if *file == "workspace.yaml" && events.is_file() {
                return;
            }
            let mut source = SessionSource::new(Harness::Copilot, id, path, mtime);
            if yaml.is_file() {
                if let Ok(meta) = yaml.metadata() {
                    source.modified_at = mtime.max(super::modified_at(meta.modified()));
                }
                match fs::read_to_string(&yaml).and_then(|text| {
                    serde_saphyr::from_str::<Workspace>(&text).map_err(|_| {
                        std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "invalid Copilot workspace YAML",
                        )
                    })
                }) {
                    Ok(ws) => {
                        source.cwd = ws.cwd.unwrap_or_default();
                        source.git_branch = ws.branch.unwrap_or_default();
                    }
                    Err(e) => found.report(&yaml, e),
                }
            }
            if *file == "events.jsonl"
                && (source.cwd.as_os_str().is_empty() || source.git_branch.is_empty())
            {
                let mut line = vec![];
                if let Ok(mut reader) = open_transcript(path)
                    && let Ok(true) = bounded_line(&mut reader, &mut line)
                    && let Ok(v) = record(&line)
                    && s(&v, "type") == "session.start"
                {
                    let context = &v["data"]["context"];
                    if source.cwd.as_os_str().is_empty() {
                        source.cwd = s(context, "cwd").into();
                    }
                    if source.git_branch.is_empty() {
                        source.git_branch = s(context, "branch").into();
                    }
                }
            }
            found.sources.push(source);
        },
    );
}

pub(super) fn optional_json(path: &Path, found: &mut Discovery) -> Value {
    if !path.is_file() {
        return Value::Null;
    }
    let read = || -> Result<Value, Error> {
        Ok(serde_json::from_reader(BufReader::new(fs::File::open(
            path,
        )?))?)
    };
    read().unwrap_or_else(|e| {
        found.report(path, e);
        Value::Null
    })
}

pub(super) fn grok(root: &Path, canceled: &dyn Fn() -> bool, found: &mut Discovery) {
    walk(
        root,
        3,
        &["chat_history.jsonl"],
        canceled,
        found,
        |path, parts, mtime, found| {
            let [encoded, dir, "chat_history.jsonl"] = parts else {
                return;
            };
            let summary = optional_json(&path.with_file_name("summary.json"), found);
            let info = &summary["info"];
            let id = s(info, "id");
            let mut source = SessionSource::new(
                Harness::Grok,
                if id.is_empty() { dir } else { id },
                path,
                mtime,
            );
            source.subagent = s(&summary, "session_kind") == "subagent";
            source.cwd = s(info, "cwd").into();
            if source.cwd.as_os_str().is_empty()
                && let Ok(decoded) = percent_encoding::percent_decode_str(encoded).decode_utf8()
                && decoded.starts_with('/')
            {
                source.cwd = decoded.as_ref().into();
            }
            found.sources.push(source);
        },
    );
}

pub(super) fn gemini(base: &Path, canceled: &dyn Fn() -> bool, found: &mut Discovery) {
    let projects = optional_json(&base.join("projects.json"), found);
    let mut roots = HashMap::new();
    let mut chats = vec![];
    let mut logs = vec![];
    let mut upgraded = HashSet::new();
    walk(
        &base.join("tmp"),
        4,
        &[".json", ".jsonl"],
        canceled,
        found,
        |path, parts, mtime, found| {
            let (project, parent) = match parts {
                [project, "chats", name] if name.starts_with("session-") => (*project, ""),
                [project, "chats", parent, _] => (*project, *parent),
                [project, "logs.json"] => (*project, ""),
                _ => return,
            };
            let ids = if !parent.is_empty() {
                let Some(id) = path.file_stem().and_then(|s| s.to_str()) else {
                    return;
                };
                HashSet::from([id.to_owned()])
            } else {
                match crate::gemini::ids(path, canceled) {
                    Ok(ids) => ids,
                    Err(e) => {
                        found.report(path, e);
                        return;
                    }
                }
            };
            let cwd = roots.entry(project.to_owned()).or_insert_with(|| {
                ["tmp", "history"]
                    .into_iter()
                    .find_map(|dir| {
                        fs::read_to_string(base.join(dir).join(project).join(".project_root"))
                            .ok()
                            .map(|v| v.trim().to_owned())
                            .filter(|v| !v.is_empty())
                    })
                    .or_else(|| {
                        projects["projects"]
                            .as_object()?
                            .iter()
                            .find(|(_, v)| *v == project)
                            .map(|(cwd, _)| cwd.clone())
                    })
                    .unwrap_or_default()
            });
            for id in ids {
                let mut source = SessionSource::new(Harness::Gemini, &id, path, mtime);
                source.cwd = PathBuf::from(&*cwd);
                source.subagent = !parent.is_empty();
                source.parent_session_id = parent.into();
                if path.ends_with("logs.json") {
                    logs.push(source)
                } else {
                    if path.extension().is_some_and(|e| e == "jsonl") {
                        upgraded.insert(path.with_extension("json"));
                    }
                    chats.push(source);
                }
            }
        },
    );
    chats.retain(|s| !upgraded.contains(&s.path));
    let primary: HashSet<_> = chats.iter().map(|s| &s.session_id).collect();
    found.sources.extend(
        logs.into_iter()
            .filter(|s| !primary.contains(&s.session_id)),
    );
    found.sources.extend(chats);
}

fn generation(file: &str) -> Option<u32> {
    let stem = file
        .strip_suffix(".zstd")
        .unwrap_or(file)
        .strip_suffix(".jsonl")?;
    if stem == "session" {
        return Some(0);
    }
    let digits = stem.strip_prefix("session.v")?;
    if digits.starts_with('0') || !digits.bytes().all(|v| v.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

pub(super) fn dsh(root: &Path, canceled: &dyn Fn() -> bool, found: &mut Discovery) {
    let mut selected = HashMap::new();
    walk(
        root,
        3,
        &[".jsonl", ".jsonl.zstd"],
        canceled,
        found,
        |path, parts, mtime, _| {
            let [_, _, file] = parts else { return };
            if let Some(version) = generation(file) {
                let rank = (version, mtime, file.ends_with(".jsonl"));
                let entry = selected
                    .entry(path.parent().map(Path::to_owned))
                    .or_insert_with(|| (rank, path.to_owned()));
                if rank > entry.0 {
                    *entry = (rank, path.to_owned())
                }
            }
        },
    );
    for ((_, mtime, _), path) in selected.into_values().take_while(|_| !canceled()) {
        match dsh_source(&path, mtime, canceled) {
            Ok(Some(source)) => found.sources.push(source),
            Ok(None) => {}
            Err(e) => found.report(&path, e),
        }
    }
}

pub(super) fn dsh_source(
    path: &Path,
    mtime: i64,
    canceled: &dyn Fn() -> bool,
) -> Result<Option<SessionSource>, Error> {
    let mut reader = open_transcript(path)?.take(16 << 20);
    let mut line = vec![];
    bounded_line(&mut reader, &mut line)?;
    let header = record(&line)?;
    if s(&header, "type") != "session" {
        return Err(Error::Invalid("invalid dsh header".into()));
    }
    let mut id = s(&header, "id");
    if id.is_empty() {
        id = path
            .parent()
            .and_then(Path::file_name)
            .and_then(|v| v.to_str())
            .unwrap_or_default();
    }
    let mut source = SessionSource::new(Harness::Dsh, id, path, mtime);
    source.cwd = s(&header, "cwd").into();
    source.parent_session_id = s(&header, "parentSession").into();
    source.subagent = !source.parent_session_id.is_empty() || s(&header, "origin") == "subagent";
    while !canceled() && bounded_line(&mut reader, &mut line)? {
        if !line.windows(12).any(|w| w == b"user/message") {
            continue;
        }
        if crate::parse_dsh_line(&line)?
            .iter()
            .any(|e| e.event_type == "turn_start")
        {
            return Ok(Some(source));
        }
    }
    Ok(None)
}

pub(super) fn muse(root: &Path, canceled: &dyn Fn() -> bool, found: &mut Discovery) {
    walk(
        root,
        3,
        &[".jsonl"],
        canceled,
        found,
        |path, parts, mtime, found| {
            let [agent, "sessions", _] = parts else {
                return;
            };
            if !agent.starts_with("agent-") {
                return;
            }
            match muse_source(path, mtime, canceled) {
                Ok(source) => found.sources.push(source),
                Err(e) => found.report(path, e),
            }
        },
    );
}

pub(super) fn muse_source(
    path: &Path,
    mtime: i64,
    canceled: &dyn Fn() -> bool,
) -> Result<SessionSource, Error> {
    let mut reader = open_transcript(path)?;
    let mut line = vec![];
    bounded_line(&mut reader, &mut line)?;
    let header = record(&line)?;
    if s(&header, "type") != "session_header" {
        return Err(Error::Invalid("missing Muse session header".into()));
    }
    let mut source = SessionSource::new(Harness::Muse, s(&header, "session_id"), path, mtime);
    if source.session_id.is_empty() {
        source.session_id = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
    }
    let mut chat = false;
    let mut subagent = false;
    let mut first = true;
    while !canceled() && bounded_line(&mut reader, &mut line)? {
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let v = record(&line)?;
        let origin = s(&v, "source");
        chat |= matches!(
            origin,
            "runtime.chats" | "runtime.side_chat" | "runtime.side_chat_main"
        ) || (first && origin == "runtime.onboarding");
        first = false;
        let item = &v["item"];
        if s(item, "role") == "user"
            && text(item.get("parts").unwrap_or(&item["text"]))
                .trim_start()
                .starts_with("[Subagent Context] You are running as a subagent")
        {
            subagent = true;
        }
        if origin == "runtime.side_chat" && !source.is_fork {
            source.is_fork = true;
            source.forked_at = super::activity_time(&v["created_at"])?;
        }
    }
    source.subagent = subagent || !chat;
    Ok(source)
}
