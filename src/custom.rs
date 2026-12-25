//! Explicit opt-in discovery for named agents and application-defined formats.
use super::{Discovery, Harness, SessionSource, history, layouts, modified_at};
use crate::{Error, ParsedEvent};
use glob::{MatchOptions, Pattern};
use std::{
    collections::HashSet,
    io,
    path::{Component, Path, PathBuf},
};
use walkdir::WalkDir;

/// A reader for stored sessions. Clone inexpensive handles, not transcript data.
/// The default discovery method treats each file as one session.
pub trait SessionReader: Clone {
    /// Append the sessions in this file. Multi-session readers may report
    /// individual failures with [Discovery::report] and keep scanning.
    fn discover_file(
        &self,
        path: &Path,
        modified: i64,
        _canceled: &dyn Fn() -> bool,
        found: &mut Discovery<Self>,
    ) -> Result<(), Error> {
        found
            .sources
            .push(file_source(self.clone(), path, modified)?);
        Ok(())
    }
    /// Emit events in recorded order, stopping as soon as the visitor returns false.
    fn visit(
        &self,
        source: &SessionSource<Self>,
        emit: &mut dyn FnMut(ParsedEvent) -> bool,
    ) -> Result<(), Error>;
}

fn file_source<R>(reader: R, path: &Path, modified: i64) -> Result<SessionSource<R>, Error> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| Error::Invalid("expected a UTF-8 transcript name".into()))?;
    let plain = name
        .strip_suffix(".zst")
        .or_else(|| name.strip_suffix(".zstd"))
        .unwrap_or(name);
    let id = plain
        .rsplit_once('.')
        .filter(|(stem, _)| !stem.is_empty())
        .map_or(plain, |(stem, _)| stem);
    Ok(SessionSource::new(reader, id, path, modified))
}

impl SessionReader for Harness {
    fn visit(
        &self,
        source: &SessionSource,
        emit: &mut dyn FnMut(ParsedEvent) -> bool,
    ) -> Result<(), Error> {
        crate::session::visit_builtin(source, emit, &mut Err)
    }
    fn discover_file(
        &self,
        path: &Path,
        modified: i64,
        canceled: &dyn Fn() -> bool,
        found: &mut Discovery,
    ) -> Result<(), Error> {
        let name = path
            .file_name()
            .and_then(|v| v.to_str())
            .unwrap_or_default();
        match self {
            Harness::T3Code => crate::t3::sessions(path, canceled, found)?,
            Harness::Grokbot => found.sources.extend(
                crate::grokbot::sessions(path, canceled)?
                    .into_iter()
                    .map(|(id, time)| SessionSource::new(*self, &id, path, time)),
            ),
            Harness::Opencode => layouts::opencode_sources(path, found),
            Harness::Gemini => found.sources.extend(
                crate::gemini::ids(path, canceled)?
                    .into_iter()
                    .map(|id| SessionSource::new(*self, &id, path, modified)),
            ),
            Harness::Dsh => found
                .sources
                .extend(history::dsh_source(path, modified, canceled)?),
            Harness::Muse => found
                .sources
                .push(history::muse_source(path, modified, canceled)?),
            Harness::Pi => layouts::pi_source(path, &[name], modified, found),
            Harness::ClaudeCode if name.ends_with(".jsonl") => {
                layouts::claude_source(path, &["", name], modified, found)
            }
            Harness::Codex => {
                let archived = path
                    .iter()
                    .any(|component| component == "archived_sessions");
                let fallback = crate::parse_codex_rollout_path(name)
                    .map(|r| r.session_id)
                    .unwrap_or(file_source(*self, path, modified)?.session_id);
                layouts::codex_file(path, modified, found, archived, Some(fallback));
            }
            _ => {
                let mut source = file_source(*self, path, modified)?;
                if matches!(
                    (self, name),
                    (Harness::Copilot, "events.jsonl" | "workspace.yaml")
                        | (Harness::Grok, "chat_history.jsonl")
                ) && let Some(id) = path
                    .parent()
                    .and_then(Path::file_name)
                    .and_then(|s| s.to_str())
                {
                    source.session_id = id.into();
                }
                found.sources.push(source);
            }
        }
        Ok(())
    }
}

/// Discover a named agent using a built-in or caller-provided reader. Patterns
/// are relative to the supplied home (`~/` also denotes this home), never the
/// process environment. Overlapping patterns visit each file only once.
pub fn discover_custom<R: SessionReader>(
    home: &Path,
    name: &str,
    reader: R,
    patterns: &[&str],
    canceled: impl Fn() -> bool,
) -> Discovery<R> {
    let mut found = Discovery::default();
    if home.as_os_str().is_empty() || name.trim().is_empty() || patterns.is_empty() {
        found.errors.push(Error::Invalid(
            "custom discovery requires a home, name and file patterns".into(),
        ));
        return found;
    }
    let mut seen = HashSet::new();
    for pattern in patterns.iter().take_while(|_| !canceled()) {
        let (root, matcher, depth) = match plan(home, pattern) {
            Ok(Some(plan)) => plan,
            Ok(None) => continue,
            Err(error) => {
                found.report(Path::new(pattern), error);
                continue;
            }
        };
        let options = MatchOptions {
            require_literal_separator: true,
            ..MatchOptions::new()
        };
        for entry in WalkDir::new(root)
            .follow_root_links(false)
            .max_depth(depth)
            .into_iter()
            .take_while(|_| !canceled())
        {
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) => {
                    found.report(home, e);
                    continue;
                }
            };
            let path = entry.path();
            if !entry.file_type().is_file()
                || !path
                    .strip_prefix(home)
                    .is_ok_and(|p| matcher.matches_path_with(p, options))
                || !seen.insert(path.to_owned())
            {
                continue;
            }
            let meta = match entry.metadata() {
                Ok(meta) => meta,
                Err(e) => {
                    found.report(path, e);
                    continue;
                }
            };
            if let Err(e) =
                reader.discover_file(path, modified_at(meta.modified()), &canceled, &mut found)
            {
                found.report(path, e);
            }
        }
    }
    for src in &mut found.sources {
        src.custom_agent = Some(name.into());
    }
    found
        .sources
        .sort_by(|a, b| (&a.path, &a.session_id).cmp(&(&b.path, &b.session_id)));
    if canceled() {
        found.errors.push(Error::Io(io::Error::new(
            io::ErrorKind::Interrupted,
            "session discovery canceled",
        )));
    }
    found
}

// Start traversal at the literal prefix. Check every ancestor, since walkdir
// alone cannot detect symlinks above its starting directory.
fn plan(home: &Path, pattern: &str) -> Result<Option<(PathBuf, Pattern, usize)>, Error> {
    let relative = if Path::new(pattern).is_absolute() {
        Path::new(pattern)
            .strip_prefix(home)
            .ok()
            .and_then(Path::to_str)
            .ok_or_else(|| Error::Invalid("absolute pattern is outside the supplied home".into()))?
    } else {
        pattern.strip_prefix("~/").unwrap_or(pattern)
    };
    let path = Path::new(relative);
    if relative.is_empty()
        || relative
            .split('/')
            .any(|part| matches!(part, "." | ".." | ""))
        || path
            .components()
            .any(|p| !matches!(p, Component::Normal(_)))
    {
        return Err(Error::Invalid(
            "expected a file pattern relative to the archive home".into(),
        ));
    }
    let matcher = Pattern::new(relative).map_err(|e| Error::Invalid(e.to_string()))?;
    let mut root = home.to_owned();
    let mut depth = relative.split('/').count();
    for part in relative
        .split('/')
        .take_while(|p| !p.contains(['*', '?', '[']))
    {
        root.push(part);
        depth -= 1;
        match root.symlink_metadata() {
            Ok(meta) if meta.is_symlink() => return Ok(None),
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        }
    }
    if relative.split('/').any(|p| p == "**") {
        depth = usize::MAX;
    }
    Ok(Some((root, matcher, depth)))
}
