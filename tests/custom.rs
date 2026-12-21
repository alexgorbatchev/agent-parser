//! Exercise the public extension point from outside the crate.
use agent_parser::*;
use std::{fs, io::BufRead, path::Path};
use tempfile::tempdir;

#[derive(Clone)]
struct Notes;
impl SessionReader for Notes {
    fn visit(
        &self,
        source: &SessionSource<Self>,
        emit: &mut dyn FnMut(ParsedEvent) -> bool,
    ) -> Result<(), Error> {
        for line in open_transcript(&source.path)?.lines() {
            let line = line?;
            let (timestamp, body) = line
                .split_once('|')
                .ok_or_else(|| Error::Invalid("missing separator".into()))?;
            if !emit(ParsedEvent {
                event_type: "agent_message".into(),
                timestamp: timestamp
                    .parse()
                    .map_err(|_| Error::Invalid("invalid time".into()))?,
                data: EventData {
                    content: Some(body.to_owned()),
                    ..Default::default()
                },
                ..Default::default()
            }) {
                break;
            }
        }
        Ok(())
    }
}

#[test]
fn caller_defined_format_streams_compressed_files_and_honors_stop() {
    let home = tempdir().unwrap();
    fs::create_dir_all(home.path().join("notes/old")).unwrap();
    fs::write(
        home.path().join("notes/old/first.log.zst"),
        zstd::encode_all(b"123|hello\nbroken".as_slice(), 1).unwrap(),
    )
    .unwrap();
    fs::write(home.path().join("notes/recent.log"), "124|ok").unwrap();
    let mut found = discover_custom(
        home.path(),
        "notes",
        Notes,
        &["notes/**/*.log*", "notes/old/first.log.zst", "absent/*"],
        || false,
    );
    assert!(found.errors.is_empty(), "{:?}", found.errors);
    assert_eq!(found.sources.len(), 2);
    let first = &mut found.sources[0];
    assert_eq!(first.session_id, "first");
    assert_eq!(first.custom_agent.as_deref(), Some("notes"));
    first.cwd = "/project".into();
    first.git_branch = "main".into();
    let mut seen = vec![];
    visit_session_events(first, |e| {
        seen.push(e);
        false
    })
    .unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].timestamp, 123);
    assert_eq!(seen[0].cwd, "/project");
    assert_eq!(seen[0].git_branch, "main");
    assert_eq!(seen[0].data.content.as_deref(), Some("hello"));
    assert!(visit_session_events(first, |_| true).is_err());
}

#[test]
fn named_aliases_reuse_parsers_and_metadata() {
    let home = tempdir().unwrap();
    let folder = home.path().join(".bot/sessions");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("abc.jsonl"),r#"{"type":"user","sessionId":"abc","cwd":"/bot","message":{"role":"user","content":"question"}}"#).unwrap();
    let found = discover_custom(
        home.path(),
        "bot",
        "claude".parse::<Harness>().unwrap(),
        &["~/.bot/sessions/*.jsonl", ".bot/**/abc.*"],
        || false,
    );
    assert!(found.errors.is_empty(), "{:?}", found.errors);
    assert_eq!(found.sources.len(), 1);
    let source = &found.sources[0];
    assert_eq!(source.harness, Harness::ClaudeCode);
    assert_eq!(source.custom_agent.as_deref(), Some("bot"));
    assert_eq!(source.session_id, "abc");
    assert_eq!(source.cwd, Path::new("/bot"));
    let mut prompts = vec![];
    visit_session_events(source, |e| {
        prompts.extend(e.data.last_prompt);
        true
    })
    .unwrap();
    assert_eq!(prompts, ["question"]);
    fs::write(
        folder.join("renamed.jsonl"),
        r#"{"type":"session_meta","payload":{"id":"native","forked_from_id":"parent"}}"#,
    )
    .unwrap();
    let found = discover_custom(
        home.path(),
        "rollouts",
        Harness::Codex,
        &[".bot/sessions/renamed.jsonl"],
        || false,
    );
    assert_eq!(found.sources[0].session_id, "native");
    assert!(found.sources[0].is_fork);
    fs::write(
        folder.join("without-header.log"),
        r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"example"}]}}"#,
    )
    .unwrap();
    let absolute = folder.join("*.log");
    check_alias(
        home.path(),
        Harness::Codex,
        absolute.to_str().unwrap(),
        "without-header",
    );
    assert_eq!("t3code".parse::<Harness>().unwrap(), Harness::T3Code);
}

#[test]
fn invalid_patterns_and_unreadable_stores_leave_other_sources_intact() {
    let home = tempdir().unwrap();
    let db = rusqlite::Connection::open(home.path().join("team.db")).unwrap();
    db.execute_batch("CREATE TABLE projection_threads(thread_id TEXT, branch TEXT,worktree_path TEXT,updated_at TEXT,deleted_at TEXT);
        INSERT INTO projection_threads VALUES ('one','main',NULL,'2025-01-01T00:00:00Z',NULL),('two',NULL,NULL,'2026-01-01T00:00:00Z',NULL);
        ALTER TABLE projection_threads ADD COLUMN title TEXT DEFAULT 'title';
        ALTER TABLE projection_threads ADD COLUMN created_at TEXT DEFAULT '2025-01-01T00:00:00Z';
        CREATE TABLE projection_thread_messages(thread_id TEXT,message_id TEXT,role TEXT,text TEXT,created_at TEXT);
        INSERT INTO projection_thread_messages VALUES ('two','m','user','hello','2026-01-01T00:00:00Z');").unwrap();
    fs::write(home.path().join("broken.db"), "invalid").unwrap();
    let found = discover_custom(
        home.path(),
        "team",
        Harness::T3Code,
        &["*.db", "../*", "/outside/*.db", "[bad"],
        || false,
    );
    assert_eq!(found.errors.len(), 4, "{:?}", found.errors);
    assert_eq!(found.sources.len(), 2);
    assert!(
        found
            .sources
            .iter()
            .all(|s| s.custom_agent.as_deref() == Some("team"))
    );
    assert_eq!(found.sources[1].session_id, "two");
    let mut prompts = vec![];
    visit_session_events(&found.sources[1], |e| {
        prompts.extend(e.data.last_prompt);
        true
    })
    .unwrap();
    assert_eq!(prompts, ["hello"]);
    assert!(
        discover_custom(home.path(), "", Notes, &["*"], || false)
            .errors
            .len()
            == 1
    );
    let canceled = discover_custom(home.path(), "cancel", Notes, &["*"], || true);
    assert!(canceled.sources.is_empty());
    assert!(
        matches!(&canceled.errors[..],[Error::Io(e)] if e.kind()==std::io::ErrorKind::Interrupted)
    );
}

#[cfg(unix)]
#[test]
fn globs_do_not_descend_through_directory_links() {
    let home = tempdir().unwrap();
    let outside = tempdir().unwrap();
    fs::write(outside.path().join("secret.log"), "not a transcript").unwrap();
    std::os::unix::fs::symlink(outside.path(), home.path().join("link")).unwrap();
    let found = discover_custom(
        home.path(),
        "notes",
        Notes,
        &["link/*.log", "**/*.log", "link/secret.log"],
        || false,
    );
    assert!(found.sources.is_empty());
}

fn check_alias(home: &Path, harness: Harness, file: &str, id: &str) {
    let found = discover_custom(home, "archive", harness, &[file], || false);
    assert!(found.errors.is_empty(), "{harness} {:?}", found.errors);
    assert_eq!(found.sources.len(), 1, "{harness}");
    let src = &found.sources[0];
    assert_eq!(src.session_id, id, "{harness}");
    let mut content = vec![];
    visit_session_events(src, |e| {
        content.extend(e.data.last_prompt.or(e.data.content));
        true
    })
    .unwrap();
    assert_eq!(content, ["example"], "{harness}");
}

#[test]
fn named_readers_handle_native_headers_and_directory_named_chats() {
    let home = tempdir().unwrap();
    fs::create_dir(home.path().join("chat")).unwrap();
    for (reader, path, id, body) in [
        (
            Harness::Grok,
            "chat/chat_history.jsonl",
            "chat",
            r#"{"type":"user","content":"example"}"#,
        ),
        (
            Harness::Copilot,
            "chat/events.jsonl",
            "chat",
            r#"{"type":"user.message","data":{"content":"example"}}"#,
        ),
        (
            Harness::Agy,
            "example.jsonl",
            "example",
            r#"{"type":"USER_INPUT","source":"USER_EXPLICIT","content":"<USER_REQUEST>example</USER_REQUEST>"}"#,
        ),
        (
            Harness::Cursor,
            "session.jsonl",
            "session",
            r#"{"role":"assistant","message":"example"}"#,
        ),
        (
            Harness::Gemini,
            "gem.json",
            "native",
            r#"{"sessionId":"native","messages":[{"type":"user","content":"example"}]}"#,
        ),
        (
            Harness::Muse,
            "muse.log",
            "native",
            r#"{"type":"session_header","session_id":"native"}
{"type":"item","source":"runtime.chats","item":{"type":"message","role":"user","text":"example"}}"#,
        ),
        (
            Harness::Dsh,
            "deep.log",
            "native",
            r#"{"type":"session","id":"native"}
{"type":"user/message","data":{"source":{"kind":"user-question-reply","callId":"q"},"content":[{"type":"text","text":"example"}]}}"#,
        ),
        (
            Harness::Pi,
            "renamed.log.zst",
            "native",
            r#"{"type":"session","id":"native","cwd":"/repo"}
{"type":"message","message":{"role":"user","content":"example"}}"#,
        ),
    ] {
        let bytes = if path.ends_with(".zst") {
            zstd::encode_all(body.as_bytes(), 1).unwrap()
        } else {
            body.as_bytes().to_vec()
        };
        fs::write(home.path().join(path), bytes).unwrap();
        check_alias(home.path(), reader, path, id);
    }
}

#[test]
fn named_readers_keep_database_ids() {
    let home = tempdir().unwrap();
    rusqlite::Connection::open(home.path().join("bot.db")).unwrap().execute_batch(
        "CREATE TABLE messages(id TEXT,agent_id TEXT,role TEXT,body TEXT,timestamp_ms INTEGER,seq INTEGER);
        INSERT INTO messages VALUES ('1','bot-1','user','example',1,1);").unwrap();
    check_alias(home.path(), Harness::Grokbot, "bot.db", "bot-1");
    rusqlite::Connection::open(home.path().join("chat.db")).unwrap().execute_batch(
        r#"CREATE TABLE session(id TEXT,directory TEXT,parent_id TEXT,title TEXT,time_created INTEGER,time_updated INTEGER);
        INSERT INTO session VALUES ('chat-1','/repo',NULL,'test',1,2);
        CREATE TABLE message(id TEXT,session_id TEXT,time_created INTEGER,data TEXT);
        CREATE TABLE part(id TEXT,message_id TEXT,session_id TEXT,time_created INTEGER,data TEXT);
        INSERT INTO message VALUES ('u','chat-1',2,'{"role":"user"}');
        INSERT INTO part VALUES ('1','u','chat-1',2,'{"type":"text","text":"example"}');"#).unwrap();
    check_alias(home.path(), Harness::Opencode, "chat.db", "chat-1");
}
