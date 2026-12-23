//! T3's provider settings point to native transcripts independently of its
//! thread projections. Never start a provider or resolve a stored secret here.
use super::{Discovery, Harness, SearchPaths, layouts};
use crate::common::s;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt::Write,
    fs,
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

#[derive(Default)]
pub(super) struct Roots {
    pub dirs: HashMap<Harness, Vec<PathBuf>>,
    pub codex: Vec<(PathBuf, bool)>,
    pub opencode_files: Vec<PathBuf>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Settings {
    provider_instances: BTreeMap<String, Value>,
    providers: BTreeMap<String, Value>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct PiSettings {
    session_dir: String,
}

fn home_relative(raw: &str) -> Option<&str> {
    match raw {
        "~" => Some(""),
        _ => raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")),
    }
}

impl SearchPaths<'_> {
    // Resolve only paths with a known base. A launch-relative path depends on
    // the original workspace and must not be interpreted relative to this process.
    fn resolve(&self, raw: &str, tilde_home: Option<&Path>) -> Option<PathBuf> {
        let raw = raw.trim();
        if let Some(relative) = home_relative(raw) {
            let home = tilde_home?;
            let relative = Path::new(relative);
            return relative
                .components()
                .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
                .then(|| home.join(relative));
        }
        let path = Path::new(raw);
        if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
            return None;
        }
        if let Some(original) = self.archive_from {
            if let Ok(relative) = path.strip_prefix(original) {
                return Some(self.home.join(relative));
            }
            if !path.starts_with(self.home) {
                return None;
            }
        }
        Some(path.to_owned())
    }

    fn settings<T: DeserializeOwned + Default>(
        &self,
        path: &Path,
        found: &mut Discovery,
    ) -> Option<T> {
        let read = || -> io::Result<Option<T>> {
            if !self.contains(path)? {
                return Ok(None);
            }
            const LIMIT: u64 = 16 << 20;
            let meta = fs::metadata(path)?;
            if !meta.is_file() || meta.len() > LIMIT {
                return Err(io::Error::other(
                    "expected a settings file of at most 16 MiB",
                ));
            }
            let mut bytes = Vec::new();
            fs::File::open(path)?
                .take(LIMIT + 1)
                .read_to_end(&mut bytes)?;
            if bytes.len() > LIMIT as usize {
                return Err(io::Error::other("settings exceed 16 MiB"));
            }
            // Serde type errors can include the value that failed to decode.
            serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|_| io::Error::other("invalid settings JSON"))
        };
        match read() {
            Ok(settings) => settings,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Some(T::default()),
            Err(e) => {
                found.report(path, e);
                None
            }
        }
    }
}

const DRIVERS: [(&str, Harness); 8] = [
    ("codex", Harness::Codex),
    ("claudeAgent", Harness::ClaudeCode),
    ("pi", Harness::Pi),
    ("opencode", Harness::Opencode),
    ("antigravity", Harness::Agy),
    ("cursor", Harness::Cursor),
    ("grok", Harness::Grok),
    ("muse", Harness::Muse),
];

fn nonempty(value: &str) -> Option<&str> {
    let value = value.trim();
    (!value.is_empty()).then_some(value)
}

fn variable<'a>(instance: &'a Value, name: &str) -> Option<&'a str> {
    let entry = instance["environment"]
        .as_array()?
        .iter()
        .rev()
        .find(|entry| s(entry, "name") == name)?;
    if entry["sensitive"] == true || entry["valueRedacted"] == true || entry.get("secret").is_some()
    {
        return None;
    }
    nonempty(s(entry, "value"))
}

pub(super) fn roots(
    paths: &SearchPaths<'_>,
    base: &Path,
    harnesses: &[Harness],
    canceled: &dyn Fn() -> bool,
    found: &mut Discovery,
) -> Roots {
    let mut roots = Roots::default();
    if canceled() || !DRIVERS.iter().any(|(_, h)| harnesses.contains(h)) {
        return roots;
    }
    for profile in crate::t3::PROFILES {
        if canceled() {
            break;
        }
        let state = base.join(profile);
        let Some(settings) = paths.settings::<Settings>(&state.join("settings.json"), found) else {
            continue;
        };
        let mut excluded = HashSet::new();
        // Older servers stored a config per driver. An enabled-only default
        // instance can still refer to that config, but a new config replaces it.
        let instances = settings.provider_instances.iter().map(|(id, instance)| {
            let kind = s(instance, "driver");
            let config = instance
                .get("config")
                .or_else(|| settings.providers.get(id).filter(|_| id == kind))
                .unwrap_or(&Value::Null);
            (id, kind, instance, config)
        });
        let legacy = settings
            .providers
            .iter()
            .filter(|(id, _)| !settings.provider_instances.contains_key(*id))
            .map(|(id, config)| (id, id.as_str(), config, config));
        for (id, kind, instance, config) in instances.chain(legacy) {
            if canceled() {
                return roots;
            }
            let Some(&(_, harness)) = DRIVERS
                .iter()
                .find(|(key, h)| *key == kind && harnesses.contains(h))
            else {
                continue;
            };
            // T3 migrates an older default's parameters without copying its
            // enabled flag over an existing instance.
            if instance["enabled"] == false
                || instance["config"]["enabled"] == false
                || s(instance, "usageAccess") == "denied"
            {
                if harness == Harness::Agy {
                    let mut key = String::with_capacity(64);
                    for byte in Sha256::digest(id.as_bytes()) {
                        write!(key, "{byte:02x}").expect("writing to a String");
                    }
                    excluded.insert(key);
                }
                continue;
            }
            roots.add_instance(paths, harness, instance, config, found);
        }
        if harnesses.contains(&Harness::Agy) && !canceled() {
            // T3 keeps on-disk profiles after an instance is renamed or removed.
            let dir = state.join("providers/antigravity");
            if paths.allowed(&dir, found) {
                for entry in layouts::entries(&dir, found)
                    .into_iter()
                    .take_while(|_| !canceled())
                {
                    let name = entry.file_name();
                    let Some(name) = name.to_str() else { continue };
                    if name.len() == 64
                        && name.bytes().all(|b| b.is_ascii_hexdigit())
                        && !excluded.contains(&name.to_ascii_lowercase())
                        && entry.file_type().is_ok_and(|kind| kind.is_dir())
                    {
                        roots.add(Harness::Agy, entry.path().join("antigravity-acp/brain"));
                    }
                }
            }
        }
    }
    roots
}

impl Roots {
    fn add(&mut self, harness: Harness, dir: PathBuf) {
        self.dirs.entry(harness).or_default().push(dir);
    }

    fn add_instance(
        &mut self,
        paths: &SearchPaths<'_>,
        harness: Harness,
        instance: &Value,
        config: &Value,
        found: &mut Discovery,
    ) {
        let env = |name| variable(instance, name);
        let resolve = |raw: &str| paths.resolve(raw, Some(paths.home));
        let provider_home = |name| {
            nonempty(s(config, "homePath"))
                .or_else(|| env(name))
                .and_then(resolve)
        };
        match harness {
            Harness::Codex => {
                // A shadow home is an authentication overlay. Rollouts live
                // in the shared home, irrespective of the SQLite index path.
                let home = if s(config, "setupMode") == "managed" {
                    // T3 sets CODEX_HOME itself for managed accounts.
                    resolve(nonempty(s(config, "homePath")).unwrap_or("~/.codex"))
                } else {
                    provider_home("CODEX_HOME")
                };
                let current = match env("CODEX_SESSIONS_DIR") {
                    Some(raw) => resolve(raw),
                    None => home.as_ref().map(|dir| dir.join("sessions")),
                };
                let archived = home.map(|dir| dir.join("archived_sessions"));
                for (dir, archived) in [(current, false), (archived, true)] {
                    if let Some(dir) = dir {
                        self.codex.push((dir, archived));
                    }
                }
            }
            Harness::ClaudeCode => {
                if let Some(home) = provider_home("CLAUDE_CONFIG_DIR") {
                    self.add(harness, home.join("projects"));
                }
            }
            Harness::Pi => self.pi(paths, instance, config, found),
            Harness::Opencode => self.opencode(paths, instance),
            Harness::Agy => {
                for dir in env("ANTIGRAVITY_DATA_DIR")
                    .into_iter()
                    .flat_map(|v| v.split(','))
                    .filter_map(resolve)
                {
                    self.add(harness, dir.join("brain"));
                }
                if let Some(home) = env("GEMINI_HOME").and_then(resolve) {
                    for product in ["antigravity-acp", "antigravity-cli"] {
                        self.add(harness, home.join(product).join("brain"));
                    }
                }
            }
            Harness::Cursor | Harness::Grok | Harness::Muse => {
                let (name, subdir) = match harness {
                    Harness::Cursor => ("CURSOR_DATA_DIR", "projects"),
                    Harness::Grok => ("GROK_HOME", "sessions"),
                    _ => ("MUSE_HOME", "agents"),
                };
                if let Some(home) = env(name).and_then(resolve) {
                    self.add(harness, home.join(subdir));
                }
            }
            _ => {}
        }
    }

    fn pi(
        &mut self,
        paths: &SearchPaths<'_>,
        instance: &Value,
        config: &Value,
        found: &mut Discovery,
    ) {
        let env = |name| variable(instance, name);
        // An unresolvable launch home invalidates ~, but absolute session
        // directories can still refer to files in this archive.
        let home = match env("HOME").or_else(|| env("USERPROFILE")) {
            Some(raw) => paths.resolve(raw, Some(paths.home)),
            None => Some(paths.home.to_owned()),
        };
        let resolve = |raw: &str| paths.resolve(raw, home.as_deref());
        // A launch override only moves sessions started by T3.
        if let Some(dir) = pi_launch_dir(s(config, "launchArgs"))
            .as_deref()
            .and_then(resolve)
        {
            self.add(Harness::Pi, dir);
        }
        if let Some(dir) = env("PI_CODING_AGENT_SESSION_DIR").or_else(|| env("PI_SESSIONS_DIR")) {
            if let Some(dir) = resolve(dir) {
                self.add(Harness::Pi, dir);
            }
            return;
        }
        let agent = match env("PI_CODING_AGENT_DIR") {
            Some(raw) => resolve(raw),
            None => home.as_ref().map(|dir| dir.join(".pi/agent")),
        };
        let Some(agent) = agent else { return };
        let Some(settings) = paths.settings::<PiSettings>(&agent.join("settings.json"), found)
        else {
            return;
        };
        let raw = settings.session_dir.trim();
        if let Some(dir) = resolve(raw) {
            self.add(Harness::Pi, dir);
        } else if Path::new(raw).is_relative() && home_relative(raw).is_none() {
            self.add(Harness::Pi, agent.join("sessions"));
        }
    }

    fn opencode(&mut self, paths: &SearchPaths<'_>, instance: &Value) {
        let env = |name| variable(instance, name);
        let resolve = |raw: &str| paths.resolve(raw, Some(paths.home));
        if let Some(path) = env("OPENCODE_DB_PATH") {
            if let Some(path) = resolve(path) {
                self.opencode_files.push(path);
            }
            return;
        }
        let db = env("OPENCODE_DB");
        if let Some(raw) = db {
            if let Some(path) = resolve(raw) {
                self.opencode_files.push(path);
                return;
            }
            if raw == ":memory:"
                || Path::new(raw)
                    .components()
                    .any(|p| !matches!(p, Component::Normal(_)))
            {
                return;
            }
        }
        let dirs = match env("OPENCODE_DATA_DIR") {
            Some(dirs) => dirs.split(',').filter_map(resolve).collect(),
            None => {
                let data = match env("XDG_DATA_HOME") {
                    Some(raw) => match resolve(raw) {
                        Some(dir) => dir,
                        None => return,
                    },
                    None => paths.home.join(".local/share"),
                };
                vec![data.join("opencode")]
            }
        };
        for dir in dirs {
            if let Some(file) = db {
                self.opencode_files.push(dir.join(file));
            } else {
                self.add(Harness::Opencode, dir);
            }
        }
    }
}

fn pi_launch_dir(args: &str) -> Option<String> {
    let mut args = shlex::split(args)?.into_iter();
    let mut dir = None;
    while let Some(arg) = args.next() {
        if arg == "--session-dir" {
            dir = Some(args.next()?);
        } else if let Some(path) = arg.strip_prefix("--session-dir=") {
            dir = Some(path.to_owned());
        } else if arg == "--" {
            return None;
        } else if matches!(
            arg.as_str(),
            "--api-key"
                | "--append-system-prompt"
                | "--exclude-tools"
                | "-xt"
                | "--extension"
                | "-e"
                | "--model"
                | "--models"
                | "--name"
                | "-n"
                | "--prompt-template"
                | "--provider"
                | "--skill"
                | "--system-prompt"
                | "--theme"
                | "--thinking"
                | "--tools"
                | "-t"
                | "--tui-mode"
                | "--use-theme"
        ) {
            // A value (including a prompt) can itself look like a session flag.
            args.next()?;
        }
    }
    dir
}
