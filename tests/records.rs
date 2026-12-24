//! Identities of stored records and tolerance for damaged ones.
use agent_parser::*;
use rusqlite::Connection;
use std::{collections::HashSet, fs, path::Path};
use tempfile::tempdir;

fn write(home: &Path, path: &str, content: &str) {
    let path = home.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}
fn read(home: &Path, harness: Harness) -> (Vec<ParsedEvent>, Vec<Error>) {
    let options = DiscoverOptions {
        home: home.into(),
        harnesses: vec![harness],
    };
    let found = discover_archive(&options, || false);
    assert!(found.errors.is_empty(), "{:?}", found.errors);
    assert_eq!(found.sources.len(), 1, "{harness}");
    let (mut events, mut errors) = (vec![], vec![]);
    visit_stored_session(
        &found.sources[0],
        |event| {
            events.push(event);
            true
        },
        |error| errors.push(error),
    )
    .unwrap();
    (events, errors)
}
fn ids(events: &[ParsedEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| Some(event.record.as_ref()?.id.clone()))
        .collect()
}
const CODEX: &str = ".codex/sessions/2026/01/01/rollout-2026-01-01T00-00-00-0199c0de-1111-7222-8333-444455556666.jsonl";
const CODEX_HEADER: &str = r#"{"type":"session_meta","timestamp":"2026-01-01T00:00:00Z","payload":{"id":"0199c0de-1111-7222-8333-444455556666","cwd":"/work"}}"#;
fn codex(ordinal: Option<u64>, text: &str) -> String {
    let ordinal = ordinal.map_or(String::new(), |n| format!(r#""ordinal":{n},"#));
    format!(
        r#"{{{ordinal}"type":"response_item","timestamp":"2026-01-01T00:00:01Z","payload":{{"type":"message","role":"user","content":[{{"type":"input_text","text":"{text}"}}]}}}}"#
    )
}

#[test]
fn transcript_records_use_native_ids_or_position_and_content() {
    let id = |harness, line: &str, offset| transcript_record_id(harness, line.as_bytes(), offset);
    assert_eq!(id(Harness::ClaudeCode, r#"{"uuid":"u"}"#, 5), "uuid:u");
    assert_eq!(id(Harness::Pi, r#"{"id":"p"}"#, 5), "id:p");
    let numbered = id(Harness::Codex, r#"{"ordinal":3}"#, 5);
    assert!(numbered.starts_with("ordinal:3:"));
    assert_eq!(numbered, id(Harness::Codex, r#"{"ordinal":3}"#, 99));
    assert_ne!(numbered, id(Harness::Codex, r#"{"ordinal":3,"a":1}"#, 5));
    for (harness, line) in [
        (Harness::Agy, r#"{"uuid":"u","id":"i","ordinal":1}"#),
        (Harness::ClaudeCode, r#"{"uuid":""}"#),
        (Harness::ClaudeCode, "broken"),
    ] {
        assert!(id(harness, line, 7).starts_with("at:7:"), "{line}");
        assert_ne!(id(harness, line, 7), id(harness, line, 8));
    }
}

#[test]
fn line_identities_do_not_depend_on_compression_or_an_unwritten_line_ending() {
    let lines = [
        CODEX_HEADER.to_owned(),
        codex(None, "yes"),
        codex(None, "yes"),
    ];
    let content = lines.join("\n");
    let mut found = Vec::new();
    for (suffix, bytes) in [
        ("", content.clone().into_bytes()),
        ("", format!("{content}\n").into_bytes()),
        (
            ".zst",
            zstd::encode_all(format!("{content}\n").as_bytes(), 0).unwrap(),
        ),
    ] {
        let dir = tempdir().unwrap();
        let path = dir.path().join(format!("{CODEX}{suffix}"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
        found.push(ids(&read(dir.path(), Harness::Codex).0));
    }
    assert_eq!(found[0], found[1]);
    assert_eq!(found[1], found[2]);
    assert_eq!(found[0].iter().collect::<HashSet<_>>().len(), 3);
    let end = content.len() as u64 + 1;
    assert_eq!(
        found[0][2],
        transcript_record_id(Harness::Codex, lines[2].as_bytes(), end)
    );
}

#[test]
fn a_damaged_line_is_reported_and_the_rest_is_still_read() {
    let dir = tempdir().unwrap();
    let lines = [
        CODEX_HEADER.into(),
        codex(Some(1), "a"),
        "{\"cut".into(),
        codex(Some(2), "b"),
    ];
    write(dir.path(), CODEX, &(lines.join("\n") + "\n"));
    let (events, errors) = read(dir.path(), Harness::Codex);
    let texts: Vec<_> = events
        .iter()
        .filter_map(|event| event.data.content.as_deref())
        .collect();
    assert_eq!(texts, ["a", "b"]);
    assert_eq!(errors.len(), 1);
    // The strict reader keeps ending at the damage.
    let options = DiscoverOptions {
        home: dir.path().into(),
        harnesses: vec![Harness::Codex],
    };
    let source = &discover_archive(&options, || false).sources[0];
    assert!(visit_session_events(source, |_| true).is_err());
}

#[test]
fn rewritten_records_keep_their_id_and_change_revision() {
    let session = |text: &str| {
        let dir = tempdir().unwrap();
        write(
            dir.path(),
            ".gemini/tmp/project/chats/session-1.json",
            &format!(
                r#"{{"sessionId":"g","projectHash":"p","messages":[
                {{"id":"m1","type":"user","timestamp":"2026-01-01T00:00:00Z","content":"{text}"}},
                {{"type":"user","timestamp":"2026-01-01T00:00:00Z","content":"unnamed"}}]}}"#
            ),
        );
        let records: Vec<_> = read(dir.path(), Harness::Gemini)
            .0
            .into_iter()
            .filter_map(|event| event.record)
            .collect();
        records
    };
    let (first, second) = (session("draft"), session("final"));
    assert_eq!(first[0].id, "message:m1");
    assert_eq!(first[0].id, second[0].id);
    assert_ne!(first[0].revision, second[0].revision);
    assert_eq!(first[1], second[1]);
    assert_eq!(first[1].id, "at:1");
}

#[test]
fn records_are_never_serialized() {
    let dir = tempdir().unwrap();
    write(
        dir.path(),
        CODEX,
        &format!("{CODEX_HEADER}\n{}\n", codex(Some(1), "a")),
    );
    let (events, _) = read(dir.path(), Harness::Codex);
    assert!(events[1].record.is_some());
    assert!(
        serde_json::to_value(&events[1])
            .unwrap()
            .get("record")
            .is_none()
    );
}

#[test]
fn database_rows_identify_t3_and_grok_bot_records() {
    let dir = tempdir().unwrap();
    let path = dir.path().join(".t3/userdata/statev2.sqlite");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let db = Connection::open(path).unwrap();
    db.execute_batch(r#"CREATE TABLE orchestration_v2_projection_threads(thread_id TEXT,project_id TEXT,title TEXT,created_at TEXT,updated_at TEXT,archived_at TEXT,deleted_at TEXT,payload_json TEXT);
        CREATE TABLE orchestration_v2_projection_turn_items(turn_item_id TEXT,thread_id TEXT,run_id TEXT,ordinal INTEGER,payload_json TEXT);
        CREATE TABLE orchestration_v2_projection_runs(run_id TEXT,thread_id TEXT,provider_thread_id TEXT,payload_json TEXT);
        CREATE TABLE orchestration_v2_projection_provider_threads(provider_thread_id TEXT,thread_id TEXT,payload_json TEXT);
        CREATE TABLE orchestration_v2_projection_provider_turns(thread_id TEXT,ordinal INTEGER,provider_turn_id TEXT,payload_json TEXT);
        INSERT INTO orchestration_v2_projection_threads VALUES('t','p','T','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z',NULL,NULL,'{}');
        INSERT INTO orchestration_v2_projection_provider_threads VALUES('known','t','{"nativeThreadRef":{"driver":"codex","nativeId":"native","strength":"strong"}}');
        INSERT INTO orchestration_v2_projection_runs VALUES('r','t',NULL,'{}');
        INSERT INTO orchestration_v2_projection_turn_items VALUES('i','t','r',0,'{"id":"i","type":"user_message","text":"ask","updatedAt":"2026-01-01T00:00:05Z"}');
        INSERT INTO orchestration_v2_projection_provider_turns VALUES('t',0,'turn','{"providerThreadId":"known","completedAt":"2026-01-01T00:00:06Z","turnTokenUsage":{"usageStatus":"complete","inputTokens":1,"outputTokens":1}}');"#).unwrap();
    drop(db);
    let (events, _) = read(dir.path(), Harness::T3Code);
    assert_eq!(ids(&events), ["item:i", "turn:turn"]);
    let item = events[1].record.as_ref().unwrap();
    assert!(item.revision.is_some());
    assert_eq!(item.updated_at, Some(1_767_225_605_000));
    // The run is known to have no provider thread, so its work has no native session.
    assert_eq!(events[1].data.native_session, None);
    assert!(events[2].data.native_session.is_some());
}

#[test]
fn newer_permission_and_retry_records_are_accepted() {
    let mut codex = CodexParser::new();
    let context = br#"{"type":"turn_context","timestamp":"2026-01-01T00:00:00Z","payload":{"cwd":"/work","model":"new-model","approval_policy":{"granular":{"rules":true}}}}"#;
    let events = codex.parse_line(context).unwrap();
    assert_eq!(events[0].event_type, "model_change");
    assert_eq!(events[0].data.model.as_deref(), Some("new-model"));

    let mut claude = ClaudeCodeParser::new();
    let retry = br#"{"type":"system","subtype":"api_error","uuid":"u","timestamp":"2026-01-01T00:00:00Z","retryAttempt":1,"error":{"message":"offline","isNetworkDown":true}}"#;
    // A retry is not a failed turn, so it must not look like an error.
    assert!(claude.parse_line(retry).unwrap().is_empty());
    let wrong = br#"{"type":"assistant","error":{"message":"x"}}"#;
    assert!(claude.parse_line(wrong).is_err());
}
