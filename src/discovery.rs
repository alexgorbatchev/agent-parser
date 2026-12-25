use crate::{Error, activity::activity_time, common::s};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashSet,
    fmt,
    fs::{self, File},
    io::{self, BufRead, BufReader, Read},
    path::{Path, PathBuf},
    str::FromStr,
};
use walkdir::WalkDir;

#[path = "custom.rs"]
mod custom;
#[path = "history_layouts.rs"]
mod history;
#[path = "discovery_layouts.rs"]
mod layouts;
#[path = "t3_providers.rs"]
mod t3_providers;

pub use custom::{SessionReader, discover_custom};

const MAX_LINE_BYTES: u64 = 256 << 20;

/// A harness whose stored sessions this crate can discover.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Harness {
    Agy,
    #[serde(alias = "claude")]
    ClaudeCode,
    Codex,
    Opencode,
    Pi,
    Copilot,
    Cursor,
    Dsh,
    Gemini,
    Grok,
    Grokbot,
    Muse,
    #[serde(rename = "t3-code", alias = "t3code")]
    T3Code,
}

impl Harness {
    pub const ALL: [Self; 13] = [
        Self::ClaudeCode,
        Self::Codex,
        Self::Pi,
        Self::Opencode,
        Self::Agy,
        Self::Copilot,
        Self::Cursor,
        Self::Dsh,
        Self::Gemini,
        Self::Grok,
        Self::Grokbot,
        Self::Muse,
        Self::T3Code,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Agy => "agy",
            Self::ClaudeCode => "claude-code",
            Self::Codex => "codex",
            Self::Opencode => "opencode",
            Self::Pi => "pi",
            Self::Copilot => "copilot",
            Self::Cursor => "cursor",
            Self::Dsh => "dsh",
            Self::Gemini => "gemini",
            Self::Grok => "grok",
            Self::Grokbot => "grokbot",
            Self::Muse => "muse",
            Self::T3Code => "t3-code",
        }
    }
}

impl fmt::Display for Harness {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output.write_str(self.as_str())
    }
}

impl FromStr for Harness {
    type Err = Error;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        let name = match name {
            "claude" => "claude-code",
            "t3code" => "t3-code",
            other => other,
        };
        Self::ALL
            .into_iter()
            .find(|harness| harness.as_str() == name)
            .ok_or_else(|| Error::Invalid(format!("unknown harness {name:?}")))
    }
}

/// A transcript, or a session within a shared SQLite database.
/// Timestamps are in Unix milliseconds.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionSource<R = Harness> {
    pub harness: R,
    /// Name supplied for a custom agent. Absent for standard discovery.
    pub custom_agent: Option<String>,
    pub session_id: String,
    pub parent_session_id: String,
    pub path: PathBuf,
    pub cwd: PathBuf,
    pub git_branch: String,
    pub subagent: bool,
    pub is_fork: bool,
    /// Parent history at or before this timestamp may be replayed in the fork.
    pub forked_at: Option<i64>,
    pub archived: bool,
    pub modified_at: i64,
}

impl<R> SessionSource<R> {
    pub fn new(harness: R, session_id: &str, path: &Path, modified_at: i64) -> Self {
        Self {
            harness,
            custom_agent: None,
            session_id: session_id.into(),
            parent_session_id: String::new(),
            path: path.into(),
            cwd: PathBuf::new(),
            git_branch: String::new(),
            subagent: false,
            is_fork: false,
            forked_at: None,
            archived: false,
            modified_at,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct DiscoverOptions {
    /// Empty selects the current user's home directory for standard locations.
    pub home: PathBuf,
    /// Empty scans all harnesses.
    pub harnesses: Vec<Harness>,
}

/// Readable sessions and independent discovery errors. Errors retain partial results.
#[derive(Debug)]
pub struct Discovery<R = Harness> {
    pub sources: Vec<SessionSource<R>>,
    pub errors: Vec<Error>,
}
impl<R> Default for Discovery<R> {
    fn default() -> Self {
        Self {
            sources: vec![],
            errors: vec![],
        }
    }
}

/// Discover stored sessions without modifying their files or databases.
pub fn discover_sessions(options: &DiscoverOptions) -> Discovery {
    discover_sessions_until(options, || false)
}

/// Discover stored sessions, returning sorted partial results when cancellation is requested.
pub fn discover_sessions_until(
    options: &DiscoverOptions,
    is_canceled: impl Fn() -> bool,
) -> Discovery {
    discover(options, None, &is_canceled)
}

/// Discover sessions under an explicit archived home without consulting
/// environment overrides or falling back to the current user's home.
pub fn discover_archive(options: &DiscoverOptions, is_canceled: impl Fn() -> bool) -> Discovery {
    discover(options, Some(&options.home), &is_canceled)
}

/// As [discover_archive], mapping absolute provider paths recorded under the
/// original home into the copied home in [DiscoverOptions]. The original
/// directory need not exist and is never used as a search location.
pub fn discover_archive_from(
    options: &DiscoverOptions,
    original_home: &Path,
    is_canceled: impl Fn() -> bool,
) -> Discovery {
    if !original_home.is_absolute() {
        return Discovery {
            errors: vec![Error::Invalid(
                "original archive home must be absolute".into(),
            )],
            ..Default::default()
        };
    }
    discover(options, Some(original_home), &is_canceled)
}

struct SearchPaths<'a> {
    home: &'a Path,
    archive_from: Option<&'a Path>,
    archive_root: Option<PathBuf>,
}

impl SearchPaths<'_> {
    // Check the final directory or database. Even a default location inside
    // a copied home can be a link to the machine from which it was copied.
    fn contains(&self, path: &Path) -> io::Result<bool> {
        match &self.archive_root {
            Some(root) => Ok(fs::canonicalize(path)?.starts_with(root)),
            None => Ok(true),
        }
    }

    fn allowed(&self, path: &Path, found: &mut Discovery) -> bool {
        match self.contains(path) {
            Ok(allowed) => allowed,
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            Err(e) => {
                found.report(path, e);
                false
            }
        }
    }
}

fn discover(
    options: &DiscoverOptions,
    archive_from: Option<&Path>,
    is_canceled: &dyn Fn() -> bool,
) -> Discovery {
    if archive_from.is_some() && options.home.as_os_str().is_empty() {
        return Discovery {
            errors: vec![Error::Invalid("archive home is required".into())],
            ..Default::default()
        };
    }
    let mut found = Discovery::default();
    let home = if options.home.as_os_str().is_empty() {
        match std::env::home_dir() {
            Some(path) => path,
            None => {
                found
                    .errors
                    .push(Error::Invalid("could not resolve home directory".into()));
                return found;
            }
        }
    } else {
        options.home.clone()
    };

    let configured = |name: &str| {
        if archive_from.is_some() {
            return None;
        }
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let harnesses = if options.harnesses.is_empty() {
        &Harness::ALL[..]
    } else {
        &options.harnesses
    };
    let archive_root = if archive_from.is_some() {
        match fs::canonicalize(&home) {
            Ok(root) => Some(root),
            Err(e) => {
                if e.kind() != io::ErrorKind::NotFound {
                    found.report(&home, e);
                }
                return found;
            }
        }
    } else {
        None
    };
    let locations = SearchPaths {
        home: &home,
        archive_from,
        archive_root,
    };
    let t3_base = configured("T3CODE_HOME").unwrap_or_else(|| home.join(".t3"));
    let mut extra = t3_providers::roots(&locations, &t3_base, harnesses, is_canceled, &mut found);
    let mut selected = HashSet::new();
    for &harness in harnesses {
        if is_canceled() {
            break;
        }
        if !selected.insert(harness) {
            continue;
        }
        // Account homes can be separate even when the actual session directories are linked.
        let mut seen = HashSet::new();
        let mut first = |path: &Path, found: &mut Discovery| {
            locations.allowed(path, found) && seen.insert(root_identity(path))
        };
        let mut roots = |mut standard: Vec<PathBuf>, found: &mut Discovery| {
            standard.extend(extra.dirs.remove(&harness).unwrap_or_default());
            standard.retain(|p| !is_canceled() && first(p, found));
            standard.into_iter().take_while(|_| !is_canceled())
        };
        let mut scan = |base: PathBuf, read: fn(&Path, &dyn Fn() -> bool, &mut Discovery)| {
            for root in roots(vec![base], &mut found) {
                read(&root, is_canceled, &mut found);
            }
        };
        match harness {
            Harness::T3Code => crate::t3::discover(
                &t3_base,
                |path, found| locations.allowed(path, found),
                is_canceled,
                &mut found,
            ),
            Harness::Cursor => scan(
                configured("CURSOR_DATA_DIR")
                    .unwrap_or_else(|| home.join(".cursor"))
                    .join("projects"),
                history::cursor,
            ),
            Harness::Gemini => scan(
                configured("GEMINI_CLI_HOME").unwrap_or_else(|| home.join(".gemini")),
                history::gemini,
            ),
            Harness::Copilot => scan(
                configured("COPILOT_HOME")
                    .unwrap_or_else(|| home.join(".copilot"))
                    .join("session-state"),
                history::copilot,
            ),
            Harness::Grok => scan(
                configured("GROK_HOME")
                    .unwrap_or_else(|| home.join(".grok"))
                    .join("sessions"),
                history::grok,
            ),
            Harness::Dsh => scan(
                configured("DSH_HOME")
                    .unwrap_or_else(|| home.join(".dsh"))
                    .join("sessions"),
                history::dsh,
            ),
            Harness::Muse => scan(home.join("agents"), history::muse),
            Harness::Grokbot => {
                let db = home.join("sand-data/search-index.db");
                if locations.allowed(&db, &mut found)
                    && db.is_file()
                    && let Err(error) = harness.discover_file(&db, 0, is_canceled, &mut found)
                {
                    found.report(&db, error);
                }
            }
            Harness::ClaudeCode => {
                let homes = [configured("CLAUDE_CONFIG_DIR"), Some(home.join(".claude"))];
                for root in roots(
                    homes
                        .into_iter()
                        .flatten()
                        .map(|dir| dir.join("projects"))
                        .collect(),
                    &mut found,
                ) {
                    walk(
                        &root,
                        usize::MAX,
                        &[".jsonl"],
                        is_canceled,
                        &mut found,
                        layouts::claude_source,
                    );
                }
            }
            Harness::Codex => {
                let root = configured("CODEX_HOME").unwrap_or_else(|| home.join(".codex"));
                let current =
                    configured("CODEX_SESSIONS_DIR").unwrap_or_else(|| root.join("sessions"));
                let dirs = [(current, false), (root.join("archived_sessions"), true)];
                for (root, archived) in dirs
                    .into_iter()
                    .chain(std::mem::take(&mut extra.codex))
                    .take_while(|_| !is_canceled())
                {
                    if !first(&root, &mut found) {
                        continue;
                    }
                    walk(
                        &root,
                        usize::MAX,
                        &[".jsonl", ".jsonl.zst"],
                        is_canceled,
                        &mut found,
                        |path, parts, modified, found| {
                            layouts::codex_source(path, parts, modified, found, archived);
                        },
                    );
                }
            }
            Harness::Pi => {
                let path = configured("PI_SESSIONS_DIR").unwrap_or_else(|| {
                    configured("PI_CODING_AGENT_DIR")
                        .unwrap_or_else(|| home.join(".pi/agent"))
                        .join("sessions")
                });
                for dir in roots(vec![path], &mut found) {
                    walk(
                        &dir,
                        5,
                        &[".jsonl"],
                        is_canceled,
                        &mut found,
                        layouts::pi_source,
                    );
                }
                if let Some(dir) = configured("PI_CODING_AGENT_SESSION_DIR")
                    && !is_canceled()
                    && first(&dir, &mut found)
                {
                    walk(
                        &dir,
                        1,
                        &[".jsonl"],
                        is_canceled,
                        &mut found,
                        |path, parts, modified, found| {
                            if parts.len() == 1 {
                                layouts::pi_source(path, parts, modified, found);
                            }
                        },
                    );
                }
            }
            Harness::Opencode => {
                let data = configured("XDG_DATA_HOME")
                    .unwrap_or_else(|| home.join(".local/share"))
                    .join("opencode");
                let mut files = vec![];
                let mut dirs = vec![];
                if let Some(file) = configured("OPENCODE_DB_PATH") {
                    files.push(file);
                } else if let Some(name) = configured("OPENCODE_DB") {
                    if name.as_os_str() != ":memory:" {
                        files.push(data.join(name));
                    }
                } else {
                    dirs.push(data);
                }
                for dir in roots(dirs, &mut found) {
                    files.extend(layouts::opencode_paths(&dir, &mut found));
                }
                files.append(&mut extra.opencode_files);
                let mut databases = HashSet::new();
                for path in files.into_iter().take_while(|_| !is_canceled()) {
                    if locations.allowed(&path, &mut found)
                        && path.is_file()
                        && databases.insert(root_identity(&path))
                    {
                        layouts::opencode_sources(&path, &mut found);
                    }
                }
            }
            Harness::Agy => {
                let standard = if let Some(path) = configured("AGY_SESSIONS_DIR") {
                    vec![path]
                } else {
                    [
                        configured("GEMINI_HOME").map(|path| path.join("antigravity-cli/brain")),
                        Some(home.join(".gemini/antigravity-cli/brain")),
                    ]
                    .into_iter()
                    .flatten()
                    .collect()
                };
                for root in roots(standard, &mut found) {
                    layouts::agy_sources(&root, is_canceled, &mut found);
                }
            }
        }
    }
    found.sources.sort_by(|a, b| {
        (a.harness, &a.path, &a.session_id).cmp(&(b.harness, &b.path, &b.session_id))
    });
    found.sources.dedup();
    if is_canceled() {
        found.errors.push(Error::Io(io::Error::new(
            io::ErrorKind::Interrupted,
            "session discovery canceled",
        )));
    }
    found
}

#[derive(Eq, Hash, PartialEq)]
pub(crate) enum RootIdentity {
    #[cfg(unix)]
    Inode(u64, u64),
    Path(PathBuf),
}

pub(crate) fn root_identity(path: &Path) -> RootIdentity {
    // Separate aliases of one database from copies that happen to carry the same IDs.
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(meta) = fs::metadata(path)
            && meta.ino() != 0
        {
            return RootIdentity::Inode(meta.dev(), meta.ino());
        }
    }
    RootIdentity::Path(fs::canonicalize(path).unwrap_or_else(|_| path.to_owned()))
}

/// Open a plain or zstd-compressed transcript with buffered, streaming reads.
pub fn open_transcript(path: &Path) -> Result<Box<dyn BufRead>, Error> {
    let file = BufReader::new(File::open(path)?);
    if path
        .extension()
        .is_some_and(|ext| ext == "zst" || ext == "zstd")
    {
        let mut decoder = zstd::stream::read::Decoder::with_buffer(file)?;
        decoder.window_log_max(28)?;
        Ok(Box::new(BufReader::new(decoder)))
    } else {
        Ok(Box::new(file))
    }
}

fn walk(
    root: &Path,
    max_depth: usize,
    suffixes: &[&str],
    is_canceled: &dyn Fn() -> bool,
    found: &mut Discovery,
    mut visit: impl FnMut(&Path, &[&str], i64, &mut Discovery),
) {
    let resolved = match fs::canonicalize(root) {
        Ok(path) => path,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return,
        Err(error) => {
            found.report(root, error);
            return;
        }
    };
    for entry in WalkDir::new(&resolved)
        .max_depth(max_depth)
        .into_iter()
        .take_while(|_| !is_canceled())
    {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                found.report(root, error);
                continue;
            }
        };
        let Some(name) = entry.file_name().to_str() else {
            continue;
        };
        if !entry.file_type().is_file() || !suffixes.iter().any(|suffix| name.ends_with(suffix)) {
            continue;
        }
        let Ok(relative) = entry.path().strip_prefix(&resolved) else {
            continue;
        };
        let parts = relative
            .components()
            .map(|component| component.as_os_str().to_str())
            .collect::<Option<Vec<_>>>();
        let Some(parts) = parts else { continue };
        let path = root.join(relative);
        match entry.metadata() {
            Ok(meta) => visit(&path, &parts, modified_at(meta.modified()), found),
            Err(error) => found.report(&path, error),
        }
    }
}

fn modified_at(time: io::Result<std::time::SystemTime>) -> i64 {
    time.map(|time| chrono::DateTime::<chrono::Utc>::from(time).timestamp_millis())
        .unwrap_or_default()
}

impl<R> Discovery<R> {
    pub fn report(&mut self, path: &Path, error: impl fmt::Display) {
        self.errors.push(Error::Invalid(format!(
            "discovering {}: {error}",
            path.display()
        )));
    }
}

pub(crate) fn bounded_line(reader: &mut impl BufRead, line: &mut Vec<u8>) -> Result<bool, Error> {
    line.clear();
    let size = reader.take(MAX_LINE_BYTES + 1).read_until(b'\n', line)?;
    if size as u64 > MAX_LINE_BYTES {
        return Err(Error::Invalid("transcript line exceeds 256 MiB".into()));
    }
    Ok(size != 0)
}

fn pi_header(path: &Path) -> Result<Value, Error> {
    let mut reader = open_transcript(path)?;
    let mut line = Vec::new();
    bounded_line(&mut reader, &mut line)?;
    let header: Value = serde_json::from_slice(&line)?;
    if s(&header, "type") != "session" || s(&header, "id").is_empty() {
        return Err(Error::Invalid(
            "Pi transcript does not start with a session header".into(),
        ));
    }
    Ok(header)
}
