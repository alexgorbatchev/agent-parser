//! Isolated home directories only. No running providers or user configuration.
use agent_parser::*;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};
use tempfile::tempdir;

fn file(root: &Path, name: &str, contents: impl AsRef<[u8]>) -> PathBuf {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, contents).unwrap();
    path
}

fn settings(root: &Path, instances: Value) {
    file(
        root,
        ".t3/userdata/settings.json",
        json!({"providerInstances": instances}).to_string(),
    );
}

fn options(home: &Path, harnesses: &[Harness]) -> DiscoverOptions {
    DiscoverOptions {
        home: home.into(),
        harnesses: harnesses.into(),
    }
}

fn archive(home: &Path, harnesses: &[Harness]) -> Vec<SessionSource> {
    let result = discover_archive(&options(home, harnesses), || false);
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    result.sources
}

fn ids(sources: &[SessionSource]) -> Vec<&str> {
    let mut ids: Vec<_> = sources
        .iter()
        .map(|source| source.session_id.as_str())
        .collect();
    ids.sort_unstable();
    ids
}

fn events(source: &SessionSource) -> Vec<ParsedEvent> {
    let mut events = vec![];
    visit_session_events(source, |event| {
        events.push(event);
        true
    })
    .unwrap();
    events
}

fn rollout(id: &str) -> String {
    format!(
        r#"{{"type":"session_meta","timestamp":1000,"payload":{{"id":"{id}","cwd":"/repo"}}}}
{{"type":"response_item","timestamp":2000,"payload":{{"type":"message","role":"assistant","content":[{{"type":"output_text","text":"answer"}}]}}}}
"#
    )
}

#[test]
fn native_scans_include_t3_homes_without_requiring_a_thread_database() {
    let dir = tempdir().unwrap();
    let home = dir.path();
    settings(
        home,
        json!({
            "work": {"driver":"codex", "config":{"homePath":"~/work","shadowHomePath":"~/overlay"},
                     "environment":[{"name":"CODEX_HOME","value":"~/unused"}]},
            "second": {"driver":"codex","environment":[
                {"name":"CODEX_HOME","value":"~/unused"},
                {"name":"CODEX_HOME","value":home.join("other")}]},
            "managed": {"driver":"codex","config":{"setupMode":"managed"},
                        "environment":[{"name":"CODEX_HOME","value":"~/unused"}]},
            "managedAccount": {"driver":"codex","config":{"setupMode":"managed","homePath":"~/managed"},
                               "environment":[{"name":"CODEX_HOME","value":"~/unused"}]},
            "claude": {"driver":"claudeAgent", "config":{"homePath":"~/claude"}},
            "claudeOther": {"driver":"claudeAgent","environment":[{"name":"CLAUDE_CONFIG_DIR","value":"~/alt"}]},
            "unrelated": {"driver":"example", "config":{"homePath":"~/unused"}}
        }),
    );
    for (root, id) in [
        (".codex", "regular"),
        ("work", "active"),
        ("overlay", "shadow"),
        ("unused", "wrong"),
        ("other", "second"),
        ("managed", "isolated"),
    ] {
        file(
            home,
            &format!("{root}/sessions/2026/01/01/s.jsonl"),
            rollout(id),
        );
    }
    file(
        home,
        "work/archived_sessions/old.jsonl.zst",
        zstd::stream::encode_all(rollout("archived").as_bytes(), 1).unwrap(),
    );
    file(
        home,
        "claude/projects/p/root.jsonl",
        r#"{"type":"user","sessionId":"root","message":{"content":"hi"}}"#,
    );
    file(
        home,
        "alt/projects/p/other.jsonl",
        r#"{"type":"user","sessionId":"other","message":{"content":"alt"}}"#,
    );
    let sources = archive(home, &[Harness::Codex]);
    assert_eq!(
        ids(&sources),
        ["active", "archived", "isolated", "regular", "second"]
    );
    let old = sources.iter().find(|s| s.archived).unwrap();
    assert_eq!(old.session_id, "archived");
    assert!(
        events(old)
            .iter()
            .any(|e| e.data.content.as_deref() == Some("answer"))
    );
    let claude = archive(home, &[Harness::ClaudeCode]);
    assert_eq!(ids(&claude), ["other", "root"]);
    assert!(
        events(&claude[0])
            .iter()
            .any(|e| e.data.last_prompt.as_deref() == Some("alt"))
    );
    assert_eq!(archive(home, &[]).len(), 7);
    assert!(archive(home, &[Harness::T3Code]).is_empty());
}

#[test]
fn pi_uses_launch_and_terminal_roots_and_legacy_settings_fill_only_missing_config() {
    let dir = tempdir().unwrap();
    let home = dir.path();
    settings(
        home,
        json!({
            "profile": {"driver":"pi","enabled":true,"config":{"launchArgs":"--session-dir ~/wrong --session-dir='~/launch dir' --system-prompt '--session-dir=~/wrong'"},
                        "environment":[{"name":"PI_CODING_AGENT_DIR","value":"~/agent"}]},
            "override": {"driver":"pi","enabled":true,"config":{"launchArgs":"--session-dir \"~/other dir\""},
                        "environment":[{"name":"PI_CODING_AGENT_DIR","value":"~/wrong"},
                                       {"name":"PI_CODING_AGENT_SESSION_DIR","value":"~/flat"}]}
        }),
    );
    file(
        home,
        "agent/settings.json",
        r#"{"sessionDir":"~/terminal"}"#,
    );
    for root in [
        "launch dir",
        "terminal",
        "other dir",
        "flat",
        "wrong/sessions",
        "agent/sessions",
        "wrong",
    ] {
        file(
            home,
            &format!("{root}/s.jsonl"),
            json!({"type":"session","id":root,"cwd":"/repo"}).to_string(),
        );
    }
    file(home,".t3/dev/settings.json",json!({
        "providers":{"codex":{"enabled":false,"homePath":"~/old"},"claudeAgent":{"homePath":"~/stale"}},
        "providerInstances":{"codex":{"driver":"codex","enabled":true},
                             "claudeAgent":{"driver":"claudeAgent","config":{"homePath":"~/current"}}}
    }).to_string());
    file(home, "old/sessions/x.jsonl", rollout("old"));
    file(home, "current/projects/p/valid.jsonl", "{}");
    file(home, "stale/projects/p/stale.jsonl", "{}");
    let sources = archive(home, &[]);
    assert_eq!(
        ids(&sources),
        [
            "flat",
            "launch dir",
            "old",
            "other dir",
            "terminal",
            "valid"
        ]
    );
    for source in sources.iter().filter(|s| s.harness == Harness::Pi) {
        assert_eq!(events(source)[0].event_type, "run_started");
    }
}

#[cfg(unix)]
#[test]
fn deduplicates_physical_transcript_directories_without_collapsing_distinct_sessions() {
    use std::os::unix::fs::symlink;
    let dir = tempdir().unwrap();
    let home = dir.path();
    settings(
        home,
        json!({
            "a":{"driver":"codex","config":{"homePath":"~/alias"}},
            "b":{"driver":"codex","config":{"homePath":"~/copy"}},
            "c":{"driver":"claudeAgent","config":{"homePath":"~/secondary"}}
        }),
    );
    let original = file(home, ".codex/sessions/item.jsonl", rollout("same-id"));
    let copied = file(home, "copy/sessions/item.jsonl", rollout("same-id"));
    let claude = file(home, ".claude/projects/p/one.jsonl", "{}");
    fs::create_dir(home.join("alias")).unwrap();
    symlink(home.join(".codex/sessions"), home.join("alias/sessions")).unwrap();
    symlink(home.join(".claude"), home.join("secondary")).unwrap();
    let sources = archive(home, &[]);
    assert_eq!(ids(&sources), ["one", "same-id", "same-id"]);
    for path in [original, copied, claude] {
        assert!(sources.iter().any(|s| s.path == path));
    }
}

#[test]
fn rebases_only_the_named_home_and_never_searches_the_original_or_the_cwd() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("copy");
    let original = dir.path().join("old");
    settings(
        &home,
        json!({
            "work":{"driver":"codex","config":{"homePath":original.join("acct")}},
            "relative":{"driver":"codex","config":{"homePath":"acct"}},
            "unrelated":{"driver":"codex","config":{"homePath":dir.path().join("older")}},
            "dotdot":{"driver":"codex","config":{"homePath":"~/../older"}},
            "escape":{"driver":"codex","config":{"homePath":original.join("../older")}},
            "claude":{"driver":"claudeAgent","environment":[{"name":"CLAUDE_CONFIG_DIR","value":original.join("c")}]},
            "pi":{"driver":"pi","enabled":true,"environment":[{"name":"HOME","value":original.join("piHome")}],
                  "config":{"launchArgs":"--session-dir ~/chats"}}
        }),
    );
    file(&original, "acct/sessions/s.jsonl", rollout("live"));
    file(dir.path(), "older/sessions/other.jsonl", rollout("outside"));
    file(&home, "acct/sessions/s.jsonl", rollout("archive"));
    file(&home, "c/projects/repo/claude.jsonl", "{}");
    file(
        &home,
        "piHome/chats/p.jsonl",
        r#"{"type":"session","id":"pi"}"#,
    );
    let opts = options(&home, &[]);
    assert!(archive(&home, &[]).is_empty());
    let result = discover_archive_from(&opts, &original, || false);
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert_eq!(ids(&result.sources), ["archive", "claude", "pi"]);
    assert!(
        result
            .sources
            .iter()
            .all(|source| source.path.starts_with(&home))
    );
    assert_eq!(
        discover_archive_from(&opts, Path::new("relative"), || false)
            .errors
            .len(),
        1
    );
    assert_eq!(
        discover_archive_from(&Default::default(), &original, || false)
            .errors
            .len(),
        1
    );
}

#[cfg(unix)]
#[test]
fn does_not_follow_escaped_settings_session_directories_or_databases() {
    use std::os::unix::fs::symlink;
    let dir = tempdir().unwrap();
    let home = dir.path().join("copy");
    let outside = dir.path().join("external");
    settings(
        &home,
        json!({
            "codex":{"driver":"codex","config":{"homePath":"~/overlay"}},
            "opencode":{"driver":"opencode","enabled":true,
                "environment":[{"name":"OPENCODE_DATA_DIR","value":"~/data"}]},
            "pi":{"driver":"pi","enabled":true,
                "environment":[{"name":"PI_CODING_AGENT_DIR","value":"~/pi"}]}
        }),
    );
    file(&outside, "sessions/s.jsonl", rollout("live"));
    file(&home, ".codex/sessions/s.jsonl", rollout("wanted"));
    file(&home, "leak/projects/p/leak.jsonl", "{}");
    file(&home, "leak/p.jsonl", r#"{"type":"session","id":"leak"}"#);
    for subdir in [".t3/dev", "overlay", "pi", "data"] {
        fs::create_dir_all(home.join(subdir)).unwrap();
    }
    symlink(outside.join("sessions"), home.join("overlay/sessions")).unwrap();
    symlink(
        file(&outside, "data.db", "not a database"),
        home.join("data/opencode.db"),
    )
    .unwrap();
    symlink(
        file(
            &outside,
            "settings.json",
            r#"{"providers":{"claudeAgent":{"homePath":"~/leak"}}}"#,
        ),
        home.join(".t3/dev/settings.json"),
    )
    .unwrap();
    symlink(
        file(&outside, "pi.json", r#"{"sessionDir":"~/leak"}"#),
        home.join("pi/settings.json"),
    )
    .unwrap();
    assert_eq!(ids(&archive(&home, &[])), ["wanted"]);
}

#[test]
fn malformed_profiles_do_not_hide_other_sources_or_expose_settings_values() {
    let dir = tempdir().unwrap();
    let home = dir.path();
    file(
        home,
        ".t3/dev/settings.json",
        r#"{"providerInstances":"private sentinel"}"#,
    );
    settings(
        home,
        json!({
            "ok":{"driver":"codex","config":{"homePath":"~/ok"}},
            "off":{"driver":"codex","enabled":false,"config":{"homePath":"~/hidden"}},
            "offInside":{"driver":"codex","enabled":true,"config":{"enabled":false,"homePath":"~/hidden"}},
            "blocked":{"driver":"codex","usageAccess":"denied","config":{"homePath":"~/hidden"}},
            "sensitive":{"driver":"codex","environment":[{"name":"CODEX_HOME","value":"~/hidden","sensitive":true}]},
            "redacted":{"driver":"codex","environment":[{"name":"CODEX_HOME","value":"~/hidden","valueRedacted":true}]},
            "reference":{"driver":"codex","environment":[{"name":"CODEX_HOME","value":"~/hidden","secret":{"id":"skip"}}]},
            "unknown":{"driver":"other","config":{"homePath":"~/hidden"}}
        }),
    );
    file(home, "hidden/sessions/d.jsonl", rollout("hidden"));
    file(home, "ok/sessions/d.jsonl", rollout("ok"));
    let result = discover_archive(&options(home, &[Harness::Codex, Harness::Codex]), || false);
    assert_eq!(ids(&result.sources), ["ok"]);
    assert_eq!(result.errors.len(), 1);
    assert!(!format!("{:?}", result.errors).contains("private sentinel"));
    assert!(archive(home, &[Harness::T3Code, Harness::Gemini]).is_empty());
    let path = home.join(".t3/dev/settings.json");
    fs::File::create(&path).unwrap().set_len(17 << 20).unwrap();
    let result = discover_archive(&options(home, &[]), || false);
    assert_eq!(ids(&result.sources), ["ok"]);
    assert!(result.errors[0].to_string().contains("16 MiB"));
    let stopped = discover_archive(&options(home, &[]), || true);
    assert!(
        matches!(stopped.errors.as_slice(),[Error::Io(e)] if e.kind()==std::io::ErrorKind::Interrupted)
    );
}

fn opencode(home: &Path, relative: &str, id: &str) -> PathBuf {
    let path = file(home, relative, "");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(r#"CREATE TABLE session(id TEXT,directory TEXT,parent_id TEXT,title TEXT,time_created INTEGER,time_updated INTEGER);
        CREATE TABLE message(id TEXT,session_id TEXT,time_created INTEGER,data TEXT);
        CREATE TABLE part(id TEXT,message_id TEXT,session_id TEXT,time_created INTEGER,data TEXT);"#).unwrap();
    db.execute(
        "INSERT INTO session VALUES (?1,'/repo',NULL,'test',1,2)",
        [id],
    )
    .unwrap();
    db.execute(
        r#"INSERT INTO message VALUES ('u',?1,2,'{"role":"user"}')"#,
        [id],
    )
    .unwrap();
    db.execute(
        r#"INSERT INTO part VALUES ('1','u',?1,2,'{"type":"text","text":"hello"}')"#,
        [id],
    )
    .unwrap();
    path
}

#[test]
fn opencode_database_overrides_rebase_deduplicate_and_replay_read_only() {
    let dir = tempdir().unwrap();
    let home = dir.path();
    settings(
        home,
        json!({
            "path":{"driver":"opencode","enabled":true,"environment":[
                {"name":"OPENCODE_DB_PATH","value":"/old/db/work.sqlite"},
                {"name":"OPENCODE_DB","value":"~/ignored/other.db"}]},
            "again":{"driver":"opencode","environment":[{"name":"OPENCODE_DB","value":"~/db/work.sqlite"}]},
            "file":{"driver":"opencode","environment":[
                {"name":"OPENCODE_DB","value":"team.db"},
                {"name":"XDG_DATA_HOME","value":"~/xdg"}]},
            "dirs":{"driver":"opencode","environment":[
                {"name":"OPENCODE_DATA_DIR","value":"~/first,  ~/second,  ~/first"}]},
            "ephemeral":{"driver":"opencode","environment":[
                {"name":"OPENCODE_DB","value":":memory:"},{"name":"OPENCODE_DATA_DIR","value":"~/ignored"}]},
            "missing":{"driver":"opencode","environment":[{"name":"OPENCODE_DB_PATH","value":"~/absent.db"}]}
        }),
    );
    let db = opencode(home, "db/work.sqlite", "work");
    let before = fs::read(&db).unwrap();
    opencode(home, "xdg/opencode/team.db", "team");
    opencode(home, "first/opencode.db", "one");
    opencode(home, "second/opencode-beta.db", "two");
    opencode(home, "ignored/opencode.db", "wrong");
    opencode(home, "ignored/other.db", "wrong");
    opencode(home, ".local/share/opencode/opencode.db", "default");
    #[cfg(unix)]
    fs::hard_link(&db, home.join("second/opencode-copy.db")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&db, home.join("first/opencode-alias.db")).unwrap();
    let result = discover_archive_from(
        &options(home, &[Harness::Opencode]),
        Path::new("/old"),
        || false,
    );
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert_eq!(
        ids(&result.sources),
        ["default", "one", "team", "two", "work"]
    );
    for source in &result.sources {
        assert!(
            events(source)
                .iter()
                .any(|e| e.data.last_prompt.as_deref() == Some("hello"))
        );
    }
    assert_eq!(fs::read(&db).unwrap(), before);
    assert!(!home.join("absent.db").exists());
}

fn projection(path: &Path) {
    rusqlite::Connection::open(path).unwrap().execute_batch(
        "CREATE TABLE projection_threads(thread_id TEXT,branch TEXT,worktree_path TEXT,updated_at TEXT,deleted_at TEXT,title TEXT,created_at TEXT);
        INSERT INTO projection_threads VALUES ('shared','main',NULL,'2026-01-01T00:00:00Z',NULL,'test','2026-01-01T00:00:00Z');
        CREATE TABLE projection_thread_messages(thread_id TEXT,message_id TEXT,role TEXT,text TEXT,created_at TEXT);
        INSERT INTO projection_thread_messages VALUES ('shared','u','user','hello','2026-01-01T00:00:00Z');").unwrap();
}

#[cfg(unix)]
#[test]
fn shared_current_t3_database_never_falls_through_to_the_rollback_copy() {
    let dir = tempdir().unwrap();
    let home = dir.path();
    let current = file(home, ".t3/userdata/statev2.sqlite", "");
    projection(&current);
    let legacy = file(home, ".t3/dev/state.sqlite", "");
    projection(&legacy);
    rusqlite::Connection::open(&legacy)
        .unwrap()
        .execute("UPDATE projection_threads SET thread_id='stale'", [])
        .unwrap();
    std::os::unix::fs::symlink(&current, home.join(".t3/dev/statev2.sqlite")).unwrap();
    assert_eq!(ids(&archive(home, &[Harness::T3Code])), ["shared"]);
}

#[test]
fn t3_projection_and_provider_history_are_independently_selectable() {
    let dir = tempdir().unwrap();
    let home = dir.path();
    settings(
        home,
        json!({"work":{"driver":"codex","config":{"homePath":"~/work"}}}),
    );
    file(home, "work/sessions/a.jsonl", rollout("shared"));
    let path = home.join(".t3/userdata/state.sqlite");
    projection(&path);
    let before = fs::read(&path).unwrap();
    let native = archive(home, &[Harness::Codex]);
    assert_eq!(ids(&native), ["shared"]);
    assert_eq!(native[0].harness, Harness::Codex);
    let t3 = archive(home, &[Harness::T3Code]);
    assert_eq!(ids(&t3), ["shared"]);
    assert_eq!(t3[0].harness, Harness::T3Code);
    assert!(
        events(&t3[0])
            .iter()
            .any(|e| e.data.last_prompt.as_deref() == Some("hello"))
    );
    assert_eq!(ids(&archive(home, &[])), ["shared", "shared"]);
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[test]
fn acp_profiles_keep_native_subagents_workspaces_and_exclusions() {
    let dir = tempdir().unwrap();
    let home = dir.path();
    settings(
        home,
        json!({
            "acp-team":{"driver":"antigravity","enabled":true,"environment":[
                {"name":"ANTIGRAVITY_DATA_DIR","value":"~/agy, ~/more"},
                {"name":"GEMINI_HOME","value":"~/gem"}]},
            "acp-hidden":{"driver":"antigravity","enabled":true,"usageAccess":"denied"}
        }),
    );
    let profiles = home.join(".t3/userdata/providers/antigravity");
    // The provider directory is named after the SHA-256 of its instance ID.
    let active = profiles
        .join("8d00348f7ea3fe1bb0809d2c9a500ebf81d201e0021c05406568e756448819ae/antigravity-acp");
    let denied = profiles
        .join("0ae5a99f5a528a773ab02e9fccbd2a84fb931da9c2bb522791126de64581d456/antigravity-acp");
    let retired = profiles.join("0".repeat(64)).join("antigravity-acp");
    for (root, id) in [
        (&active, "kid"),
        (&denied, "private"),
        (&retired, "old"),
        (&profiles.join("other/antigravity-acp"), "wrong"),
        (&home.join("agy"), "one"),
        (&home.join("more"), "two"),
        (&home.join("gem/antigravity-cli"), "cli"),
    ] {
        file(
            root,
            &format!("brain/{id}/.system_generated/logs/transcript.jsonl"),
            r#"{"type":"PLANNER_RESPONSE","step_index":1,"content":"answer","status":"DONE"}"#,
        );
    }
    file(
        &active,
        "brain/parent/.system_generated/subagents/kid.json",
        "{}",
    );
    let db = file(&active, "conversations/kid.db", "");
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch(
            "CREATE TABLE trajectory_metadata_blob(data BLOB);
        INSERT INTO trajectory_metadata_blob VALUES (x'3A0C66696C653A2F2F2F7265706F');",
        )
        .unwrap();
    let before = fs::read(&db).unwrap();
    let found = archive(home, &[Harness::Agy]);
    assert_eq!(ids(&found), ["cli", "kid", "old", "one", "two"]);
    let kid = found.iter().find(|s| s.session_id == "kid").unwrap();
    assert_eq!(kid.parent_session_id, "parent");
    assert!(kid.subagent);
    assert_eq!(kid.cwd, Path::new("/repo"));
    assert_eq!(events(kid)[0].data.content.as_deref(), Some("answer"));
    assert_eq!(fs::read(&db).unwrap(), before);
}

#[test]
fn compatible_project_and_agent_logs_use_their_native_readers() {
    let dir = tempdir().unwrap();
    let home = dir.path();
    settings(
        home,
        json!({
            "c":{"driver":"cursor","enabled":true,"environment":[{"name":"CURSOR_DATA_DIR","value":"~/c"}]},
            "g":{"driver":"grok","enabled":true,"environment":[{"name":"GROK_HOME","value":"~/g"}]},
            "m":{"driver":"muse","enabled":true,"environment":[{"name":"MUSE_HOME","value":"~/m"}]}
        }),
    );
    file(
        home,
        "c/projects/repo/agent-transcripts/cursor.jsonl",
        r#"{"role":"user","message":"hello"}"#,
    );
    file(
        home,
        "g/sessions/%2Frepo/grok/chat_history.jsonl",
        r#"{"type":"user","content":"hello"}"#,
    );
    file(
        home,
        "m/agents/agent-demo/sessions/muse.jsonl",
        r#"{"type":"session_header","session_id":"muse"}
{"type":"item","source":"runtime.chats","item":{"type":"message","role":"user","text":"hello"}}"#,
    );
    let sessions = archive(home, &[]);
    assert_eq!(ids(&sessions), ["cursor", "grok", "muse"]);
    for source in &sessions {
        assert!(
            events(source)
                .iter()
                .any(|e| e.data.last_prompt.as_deref() == Some("hello")),
            "{}",
            source.harness
        );
    }
}

#[test]
fn current_and_legacy_settings_use_explicit_transcript_paths() {
    let dir = tempdir().unwrap();
    let home = dir.path();
    file(
        home,
        ".t3/dev/settings.json",
        r#"{"providers":{"codex":{"homePath":"~\\legacy"},"claudeAgent":{"homePath":"~/c","enabled":false}}}"#,
    );
    settings(
        home,
        json!({
            "codex":{"driver":"codex","environment":[
                {"name":"CODEX_SESSIONS_DIR","value":"~/direct"},
                {"name":"CODEX_SQLITE_HOME","value":"~/index"}]},
            "pi":{"driver":"pi","enabled":true,"environment":[
                {"name":"PI_CODING_AGENT_DIR","value":"~/p"}]},
            "claude":{"driver":"claudeAgent","config":{"homePath":"~/fromConfig"},
                "environment":[{"name":"CLAUDE_CONFIG_DIR","value":"~/c"}]}
        }),
    );
    file(home, "legacy/sessions/l.jsonl", rollout("legacy"));
    file(home, "direct/s.jsonl", rollout("direct"));
    file(home, "index/sessions/s.jsonl", rollout("wrong"));
    file(home, "c/projects/repo/wrong.jsonl", "{}");
    file(home, "fromConfig/projects/repo/claude.jsonl", "{}");
    file(home, "p/settings.json", r#"{"sessionDir":"relative"}"#);
    file(
        home,
        "p/sessions/n.jsonl",
        r#"{"type":"session","id":"pi"}"#,
    );
    assert_eq!(
        ids(&archive(home, &[])),
        ["claude", "direct", "legacy", "pi"]
    );
}

#[cfg(unix)]
#[test]
fn archive_ignores_external_targets_even_if_the_default_root_is_an_alias() {
    use std::os::unix::fs::symlink;
    let dir = tempdir().unwrap();
    let home = dir.path().join("copy");
    let live = dir.path().join("elsewhere");
    settings(
        &home,
        json!({
            "work":{"driver":"codex","config":{"homePath":"~/.codex"}},
            "duplicate":{"driver":"opencode","environment":[{"name":"XDG_DATA_HOME","value":"~/.local/share"}]}
        }),
    );
    file(&live, "codex/sessions/s.jsonl", rollout("live"));
    symlink(live.join("codex"), home.join(".codex")).unwrap();
    let db = opencode(&live, "external.db", "live");
    fs::create_dir_all(home.join(".local/share/opencode")).unwrap();
    symlink(&db, home.join(".local/share/opencode/opencode.db")).unwrap();
    symlink(
        file(&live, "state.sqlite", "wrong"),
        home.join(".t3/userdata/state.sqlite"),
    )
    .unwrap();
    assert!(archive(&home, &[]).is_empty());
}

#[test]
fn unmapped_pi_homes_never_retarget_tilde_or_fall_back_to_stale_sessions() {
    let dir = tempdir().unwrap();
    let home = dir.path();
    settings(
        home,
        json!({
            "launch":{"driver":"pi","enabled":true, "environment":[{"name":"HOME","value":"/another/home"}],
                      "config":{"launchArgs":"--session-dir ~/unrelated"}},
            "terminal":{"driver":"pi","enabled":true,"environment":[{"name":"PI_CODING_AGENT_DIR","value":"~/agent"}]},
            "explicit":{"driver":"pi","enabled":true,"environment":[
                {"name":"HOME","value":"/another/home"},{"name":"PI_CODING_AGENT_SESSION_DIR","value":home.join("ok")}]}
        }),
    );
    file(
        home,
        "agent/settings.json",
        r#"{"sessionDir":"/another/session-dir"}"#,
    );
    for root in ["unrelated", "agent/sessions", "ok"] {
        file(
            home,
            &format!("{root}/p.jsonl"),
            json!({"type":"session","id":root}).to_string(),
        );
    }
    assert_eq!(ids(&archive(home, &[Harness::Pi])), ["ok"]);
}
