//! Synthetic T3 archives. Only columns read from the native projections are needed.
use agent_parser::*;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{fs, path::Path};
use tempfile::tempdir;

const START: &str = "2026-02-01T00:00:00.001Z";
const END: &str = "2026-02-01T00:00:01.002Z";

fn database(home: &Path, file: &str) -> Connection {
    let path = home.join(".t3").join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let db = Connection::open(path).unwrap();
    db.execute_batch(
        "CREATE TABLE projection_projects(project_id TEXT PRIMARY KEY,workspace_root TEXT);
        INSERT INTO projection_projects VALUES('project','/workspace');",
    )
    .unwrap();
    db
}
fn modern(db: &Connection) {
    db.execute_batch("CREATE TABLE orchestration_v2_projection_threads(
        thread_id TEXT PRIMARY KEY,project_id TEXT,title TEXT,created_at TEXT,updated_at TEXT,
        archived_at TEXT,deleted_at TEXT,payload_json TEXT);
        CREATE TABLE orchestration_v2_projection_messages(message_id TEXT PRIMARY KEY,thread_id TEXT,
        role TEXT,created_at TEXT,payload_json TEXT);
        CREATE TABLE orchestration_v2_projection_turn_items(turn_item_id TEXT PRIMARY KEY,
        thread_id TEXT,run_id TEXT,ordinal INTEGER,payload_json TEXT);
        CREATE INDEX item_order ON orchestration_v2_projection_turn_items(thread_id,ordinal,turn_item_id);").unwrap();
}
fn legacy(db: &Connection, id: &str) {
    db.execute_batch(
        "CREATE TABLE projection_threads(thread_id TEXT PRIMARY KEY,project_id TEXT,
        title TEXT,created_at TEXT,updated_at TEXT,deleted_at TEXT,worktree_path TEXT,branch TEXT);
        CREATE TABLE projection_thread_messages(thread_id TEXT,message_id TEXT,role TEXT,
        text TEXT,created_at TEXT);",
    )
    .unwrap();
    db.execute(
        "INSERT INTO projection_threads VALUES(?,'project','Legacy',?,?,NULL,NULL,'main')",
        (id, START, END),
    )
    .unwrap();
    for (mid, role, body, at) in [
        ("c", "assistant", "end", END),
        ("a", "user", "start", START),
        ("b", "assistant", "middle", START),
    ] {
        db.execute(
            "INSERT INTO projection_thread_messages VALUES(?,?,?,?,?)",
            (id, mid, role, body, at),
        )
        .unwrap();
    }
}
fn thread(db: &Connection, id: &str, body: Value) {
    db.execute(
        "INSERT INTO orchestration_v2_projection_threads VALUES(?,'project','Demo',?,?,?,NULL,?)",
        params![
            id,
            START,
            END,
            body["archivedAt"].as_str(),
            body.to_string()
        ],
    )
    .unwrap();
}
fn item(db: &Connection, id: &str, ordinal: i64, mut v: Value) {
    if v["id"].is_null() {
        v["id"] = json!(format!("item:{ordinal}"));
    }
    if v.get("startedAt").is_none() {
        v["startedAt"] = json!(START);
    }
    v["updatedAt"] = json!(END);
    db.execute(
        "INSERT INTO orchestration_v2_projection_turn_items VALUES(?,?,'run',?,?)",
        params![v["id"].as_str(), id, ordinal, v.to_string()],
    )
    .unwrap();
}
fn discover(home: &Path) -> Discovery {
    discover_archive(
        &DiscoverOptions {
            home: home.into(),
            harnesses: vec![Harness::T3Code],
        },
        || false,
    )
}
fn events(src: &SessionSource) -> Vec<ParsedEvent> {
    let mut out = vec![];
    visit_session_events(src, |e| {
        out.push(e);
        true
    })
    .unwrap();
    out
}
fn bodies(events: &[ParsedEvent]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|e| e.data.content.as_deref())
        .collect()
}

#[test]
fn projection_order_identity_and_single_counted_usage() {
    let dir = tempdir().unwrap();
    let db = database(dir.path(), "userdata/statev2.sqlite");
    modern(&db);
    thread(
        &db,
        "fork",
        json!({"lineage":{"parentThreadId":"original","relationshipToParent":"fork"},
        "archivedAt":END,"worktreePath":"/checkout","branch":"topic"}),
    );
    thread(&db, "child", json!({"delegatedFrom":{"threadId":"fork"}}));
    thread(&db, "removed", json!({}));
    db.execute_batch("UPDATE orchestration_v2_projection_threads SET deleted_at=updated_at WHERE thread_id='removed';
        CREATE TABLE orchestration_v2_projection_runs(run_id TEXT PRIMARY KEY,thread_id TEXT,payload_json TEXT);
        INSERT INTO orchestration_v2_projection_runs VALUES('run','fork','{\"modelSelection\":{\"model\":\"demo\"}}');
        CREATE TABLE orchestration_v2_projection_provider_turns(thread_id TEXT, ordinal INTEGER,
            provider_turn_id TEXT PRIMARY KEY,payload_json TEXT);").unwrap();
    db.execute("INSERT INTO orchestration_v2_projection_messages VALUES('m','fork','user',?,'{\"text\":\"duplicate\"}')",[START]).unwrap();
    item(
        &db,
        "fork",
        4,
        json!({"type":"assistant_message","messageId":"reply","text":"answer","phase":"final_answer"}),
    );
    item(
        &db,
        "fork",
        1,
        json!({"type":"user_message","messageId":"m","text":"hello","inputIntent":"turn_start","startedAt":null,
        "attachments":[{"type":"image","mimeType":"image/png","id":"image-id"}]}),
    );
    item(&db, "fork", 2, json!({"type":"reasoning","text":"think"}));
    item(
        &db,
        "fork",
        3,
        json!({"type":"user_message","text":"adjust","inputIntent":"steer","senderThreadId":"sender"}),
    );
    for (i,usage) in [json!({"usageStatus":"complete","inputTokens":10,"outputTokens":7,"cachedInputTokens":4,"cacheCreationTokens":2,"reasoningTokens":3}),
        json!({"usageStatus":"unavailable"}),Value::Null,json!({"localCommand":true,"inputTokens":999})].iter().enumerate(){
        let payload=json!({"completedAt":END,"model":"actual","tokenUsage":{"inputTokens":999},"turnTokenUsage":usage});
        db.execute("INSERT INTO orchestration_v2_projection_provider_turns VALUES('fork',?,?,?)",params![i as i64,i.to_string(),payload.to_string()]).unwrap();
    }
    drop(db);
    let path = dir.path().join(".t3/userdata/statev2.sqlite");
    let before = fs::read(&path).unwrap();
    let found = discover(dir.path());
    assert!(found.errors.is_empty(), "{:?}", found.errors);
    assert_eq!(found.sources.len(), 2);
    let child = &found.sources[0];
    assert!(child.subagent && !child.is_fork);
    assert_eq!(child.parent_session_id, "fork");
    assert_eq!(child.cwd, Path::new("/workspace"));
    assert_eq!(events(child).len(), 1);
    let fork = &found.sources[1];
    assert!(fork.archived && fork.is_fork && !fork.subagent);
    assert_eq!(fork.parent_session_id, "original");
    let e = events(fork);
    assert_eq!(
        e.iter().map(|e| e.event_type.as_str()).collect::<Vec<_>>(),
        [
            "run_started",
            "turn_start",
            "thinking",
            "message_absorbed",
            "agent_message",
            "usage"
        ]
    );
    assert_eq!(e[0].data.title.as_deref(), Some("Demo"));
    assert!(
        e.iter()
            .all(|e| e.cwd == "/checkout" && e.git_branch == "topic")
    );
    assert_eq!(bodies(&e), ["hello", "think", "adjust", "answer"]);
    assert_eq!(e[1].timestamp, fork.modified_at);
    assert_eq!(e[1].timestamp - e[0].timestamp, 1001);
    assert_eq!(e[1].data.images[0].file_id, "image-id");
    assert_eq!(e[1].data.model.as_deref(), Some("demo"));
    assert!(e[3].data.last_prompt.is_none());
    assert_eq!(
        e[3].data.native.as_ref().unwrap()["senderThreadId"],
        "sender"
    );
    assert_eq!(e[4].data.message_uuid.as_deref(), Some("reply"));
    assert_eq!(e[5].data.model.as_deref(), Some("actual"));
    assert_eq!(
        e[5].data.usage,
        Some(TokenUsage {
            input: 10,
            output: 7,
            cache_read: 4,
            cache_write: 2,
            reasoning: 3,
            total: 17
        })
    );
    assert_eq!(fs::read(path).unwrap(), before);
}

#[test]
fn lazy_import_skips_seeded_copies_and_rollback_database() {
    let dir = tempdir().unwrap();
    legacy(&database(dir.path(), "userdata/state.sqlite"), "stale");
    legacy(&database(dir.path(), "dev/state.sqlite"), "dev");
    let db = database(dir.path(), "userdata/statev2.sqlite");
    legacy(&db, "lazy");
    modern(&db);
    thread(&db, "lazy", json!({}));
    db.execute_batch("ALTER TABLE projection_thread_messages ADD COLUMN attachments_json TEXT;
        UPDATE projection_thread_messages SET attachments_json='[{\"type\":\"image\",\"id\":\"photo\"}]' WHERE message_id='a';
        CREATE TABLE orchestration_v2_legacy_imports(thread_id TEXT,transcript_imported_at TEXT);
        INSERT INTO orchestration_v2_legacy_imports VALUES('lazy',NULL);
        INSERT INTO projection_threads SELECT 'gone',project_id,title,created_at,updated_at,NULL,NULL,branch FROM projection_threads;
        INSERT INTO projection_threads VALUES('unmigrated','project','Old','2025-01-01T00:00:00Z','2025-01-01T00:00:00Z',NULL,'/old',NULL);").unwrap();
    thread(&db, "gone", json!({}));
    db.execute(
        "UPDATE orchestration_v2_projection_threads SET deleted_at=? WHERE thread_id='gone'",
        [END],
    )
    .unwrap();
    item(
        &db,
        "lazy",
        1,
        json!({"type":"user_message","id":"migration:v1:turn-item:a","text":"start"}),
    );
    item(
        &db,
        "lazy",
        4,
        json!({"type":"assistant_message","text":"new"}),
    );
    let found = discover(dir.path());
    assert!(found.errors.is_empty(), "{:?}", found.errors);
    assert_eq!(
        found
            .sources
            .iter()
            .map(|s| s.session_id.as_str())
            .collect::<Vec<_>>(),
        ["dev", "lazy", "unmigrated"]
    );
    assert_eq!(found.sources[0].git_branch, "main");
    assert_eq!(found.sources[2].cwd, Path::new("/old"));
    assert_eq!(
        bodies(&events(&found.sources[0])),
        ["start", "middle", "end"]
    );
    let e = events(&found.sources[1]);
    assert_eq!(bodies(&e), ["start", "middle", "end", "new"]);
    assert_eq!(e[1].data.images[0].file_id, "photo");
    db.execute(
        "UPDATE orchestration_v2_legacy_imports SET transcript_imported_at=?",
        [END],
    )
    .unwrap();
    assert_eq!(bodies(&events(&found.sources[1])), ["start", "new"]);
}

#[test]
fn tool_ids_outcomes_and_question_answers() {
    let dir = tempdir().unwrap();
    let db = database(dir.path(), "userdata/statev2.sqlite");
    modern(&db);
    thread(&db, "t", json!({}));
    for (i,v) in [
        json!({"type":"command_execution","input":"test","output":"failed","status":"failed","exitCode":1,"completedAt":END,"nativeItemRef":{"nativeId":"cmd"}}),
        json!({"type":"user_input_request","requestId":"q","questions":[{"question":"Which?"}],"questionAnswer":{"answers":{"id":"one"}}}),
        json!({"type":"dynamic_tool","toolName":"Read","input":{"path":"doc"},"output":{"content":"body"},"status":"completed"}),
        json!({"type":"subagent","prompt":"check","childThreadId":"child","result":"checked"}),
        json!({"type":"command_execution","input":"queued","status":"pending"}),
        json!({"type":"command_execution","input":"quiet","exitCode":0}),
        json!({"type":"file_change","fileName":"README","operation":"edit","oldStr":"one","newStr":"two"}),
        json!({"type":"file_search","pattern":"src","results":["src"]}),
        json!({"type":"web_search","patterns":["query"]}),
        json!({"type":"approval_request","requestId":"ask","prompt":"Proceed?"}),
        json!({"type":"compaction","summary":"compact"}),
        json!({"type":"proposed_plan","markdown":"plan"}),
        json!({"type":"error","failure":{"message":"interrupted"}}),
        json!({"type":"system_notice","message":"notice"}),
        json!({"type":"secret_request","requestId":"omit"}),
        json!({"type":"user_message","attachments":[{"type":"file","id":"f"}]})
    ].into_iter().enumerate(){item(&db,"t",i as i64,v);}
    let e = events(&discover(dir.path()).sources[0]);
    assert_eq!(e[1].data.tool_call_id.as_deref(), Some("cmd"));
    assert_eq!(e[2].data.tool_call_id, e[1].data.tool_call_id);
    assert_eq!(e[2].data.exit_code, Some(1));
    assert_eq!(e[2].data.is_error, Some(true));
    assert_eq!(e[2].timestamp - e[1].timestamp, 1001);
    assert_eq!(e[3].data.question.as_deref(), Some("Which?"));
    assert_eq!(e[3].data.tool_call_id.as_deref(), Some("q"));
    assert_eq!(e[4].data.tool_call_id, e[3].data.tool_call_id);
    assert_eq!(e[6].data.tool_output.as_deref(), Some("body"));
    assert_eq!(e[6].data.is_error, Some(false));
    assert_eq!(
        e[7].data.tool_input.as_ref().unwrap()["childThreadId"],
        "child"
    );
    assert_eq!(e[8].data.tool_output.as_deref(), Some("checked"));
    assert_eq!(e[9].event_type, "tool_call");
    assert_eq!(e[10].event_type, "tool_call");
    assert_eq!(e[11].data.exit_code, Some(0));
    assert!(e[11].data.tool_output.is_none());
    assert_eq!(
        e[12].data.file_modification.as_ref().unwrap().file_path,
        "README"
    );
    assert_eq!(bodies(&e), ["compact", "plan", "interrupted", "notice"]);
    assert_eq!(
        e.last().unwrap().data.native.as_ref().unwrap()["attachments"][0]["id"],
        "f"
    );
}

#[test]
fn message_fallback_early_stop_bad_rows_and_stale_sources() {
    let dir = tempdir().unwrap();
    let db = database(dir.path(), "userdata/statev2.sqlite");
    modern(&db);
    thread(&db, "ok", json!({}));
    thread(&db, "bad", json!({}));
    db.execute(
        "UPDATE orchestration_v2_projection_threads SET updated_at='invalid' WHERE thread_id='bad'",
        [],
    )
    .unwrap();
    db.execute("INSERT INTO orchestration_v2_projection_messages VALUES('u','ok','user',?,'{\"text\":\"fallback\"}')",[START]).unwrap();
    let found = discover(dir.path());
    assert_eq!(found.errors.len(), 1);
    let src = &found.sources[0];
    assert_eq!(bodies(&events(src)), ["fallback"]);
    item(&db, "ok", 1, json!({"type":"user_message","text":"first"}));
    db.execute(
        "INSERT INTO orchestration_v2_projection_turn_items VALUES('x','ok',NULL,2,'bad')",
        [],
    )
    .unwrap();
    visit_session_events(src, |e| e.event_type != "turn_start").unwrap();
    assert!(matches!(
        visit_session_events(src, |_| true),
        Err(Error::Json(_))
    ));
    db.execute(
        "UPDATE orchestration_v2_projection_threads SET deleted_at=?",
        [END],
    )
    .unwrap();
    assert!(visit_session_events(src, |_| true).is_err());
    drop(db);
    let bad = database(dir.path(), "dev/statev2.sqlite");
    drop(bad);
    legacy(&database(dir.path(), "dev/state.sqlite"), "backup");
    let found = discover(dir.path());
    assert_eq!(found.errors.len(), 1);
    assert_eq!(found.sources[0].session_id, "backup");
}

#[test]
fn file_changes_and_partial_usage_retain_native_evidence() {
    let home = tempdir().unwrap();
    let db = database(home.path(), "userdata/statev2.sqlite");
    modern(&db);
    thread(&db, "t", json!({}));
    item(
        &db,
        "t",
        1,
        json!({"type":"file_change","fileName":"new","operation":"create","newStr":"contents"}),
    );
    item(
        &db,
        "t",
        2,
        json!({"type":"file_change","fileName":"renamed","changes":[{"operation":"move","path":"dest","oldPath":"src"}]}),
    );
    item(
        &db,
        "t",
        3,
        json!({"type":"file_change","fileName":"many","newStr":"body","changes":[{"operation":"delete","path":"one"},{"operation":"edit","path":"two"}]}),
    );
    db.execute_batch("CREATE TABLE orchestration_v2_projection_provider_turns(thread_id TEXT, ordinal INTEGER, provider_turn_id TEXT PRIMARY KEY,payload_json TEXT);").unwrap();
    let insert = |idx: i64, u: Value| {
        db.execute(
            "INSERT INTO orchestration_v2_projection_provider_turns VALUES('t',?,?,?)",
            params![
                idx,
                idx.to_string(),
                json!({"startedAt":START,"turnTokenUsage":u}).to_string()
            ],
        )
        .unwrap();
    };
    insert(1, json!({"usageStatus":"partial","outputTokens":5}));
    let src = &discover(home.path()).sources[0];
    let e = events(src);
    let write = e[1].data.file_modification.as_ref().unwrap();
    assert_eq!(write.action, "WRITE");
    assert_eq!(write.content.as_deref(), Some("contents"));
    let moved = e[2].data.file_modification.as_ref().unwrap();
    assert_eq!(moved.previous_path, "src");
    assert_eq!(moved.file_path, "dest");
    assert!(e[3].data.file_modification.is_none());
    assert_eq!(e[4].data.usage.as_ref().unwrap().total, 5);
    assert_eq!(e[4].data.native.as_ref().unwrap()["usageStatus"], "partial");
    insert(
        2,
        json!({"usageStatus":"complete","inputTokens":i64::MAX,"outputTokens":1}),
    );
    assert!(matches!(
        visit_session_events(src, |_| true),
        Err(Error::Invalid(_))
    ));
}

fn providers(db: &Connection) {
    db.execute_batch(
        "CREATE TABLE orchestration_v2_projection_provider_threads(provider_thread_id TEXT PRIMARY KEY,
            thread_id TEXT,payload_json TEXT);
        CREATE TABLE orchestration_v2_projection_provider_turns(thread_id TEXT,ordinal INTEGER,
            provider_turn_id TEXT PRIMARY KEY,payload_json TEXT);
        CREATE TABLE orchestration_v2_projection_runs(run_id TEXT PRIMARY KEY,thread_id TEXT,
            provider_thread_id TEXT,payload_json TEXT);
        CREATE TABLE orchestration_v2_projection_subagents(subagent_id TEXT PRIMARY KEY,thread_id TEXT,
            run_id TEXT,child_thread_id TEXT,origin TEXT);",
    )
    .unwrap();
}
fn provider(db: &Connection, id: &str, thread: &str, driver: &str, native: &str, strength: &str) {
    let payload =
        json!({"nativeThreadRef":{"driver":driver,"nativeId":native,"strength":strength}});
    db.execute(
        "INSERT INTO orchestration_v2_projection_provider_threads VALUES(?,?,?)",
        params![id, thread, payload.to_string()],
    )
    .unwrap();
}
fn links(home: &Path, thread: &str) -> Vec<(String, Option<(Harness, String)>)> {
    let found = discover(home);
    let source = found
        .sources
        .iter()
        .find(|source| source.session_id == thread)
        .unwrap();
    events(source)
        .into_iter()
        .map(|event| {
            let link = event.data.native_session;
            (
                event.event_type,
                link.map(|link| (link.harness, link.session_id)),
            )
        })
        .collect()
}

#[test]
fn events_name_the_native_session_that_also_records_them() {
    let dir = tempdir().unwrap();
    let db = database(dir.path(), "userdata/statev2.sqlite");
    modern(&db);
    providers(&db);
    thread(&db, "mixed", json!({}));
    provider(&db, "p1", "mixed", "codex", "codex-session", "strong");
    provider(
        &db,
        "p2",
        "mixed",
        "claudeAgent",
        "claude-session",
        "strong",
    );
    provider(&db, "p3", "mixed", "codex", "guess", "weak");
    provider(&db, "p4", "mixed", "someone-new", "unknown", "strong");
    for (ordinal, provider) in ["p1", "p2", "p3", "p4", ""].iter().enumerate() {
        item(
            &db,
            "mixed",
            ordinal as i64,
            json!({"type":"assistant_message","text":"hi","providerThreadId":provider}),
        );
    }
    item(
        &db,
        "mixed",
        5,
        json!({"type":"system_notice","message":"n","providerThreadId":"p1"}),
    );
    item(
        &db,
        "mixed",
        6,
        json!({"type":"approval_request","requestId":"r","prompt":"ok?","providerThreadId":"p1"}),
    );
    let usage = json!({"providerThreadId":"p2","completedAt":END,"turnTokenUsage":{"usageStatus":"complete","inputTokens":1,"outputTokens":1}});
    db.execute(
        "INSERT INTO orchestration_v2_projection_provider_turns VALUES('mixed',0,'t',?)",
        [usage.to_string()],
    )
    .unwrap();

    // One session covers rows that name no provider thread.
    thread(&db, "single", json!({}));
    let pi = "/home/u/.pi/agent/sessions/--work--/2026-02-01T00-00-00-001Z_pi-session.jsonl";
    provider(&db, "p5", "single", "pi", pi, "strong");
    item(
        &db,
        "single",
        0,
        json!({"id":"single","type":"user_message","text":"ask"}),
    );

    // Built-in subagents ran inside the parent's session, found by run, then by parent thread.
    for (child, parent, run) in [
        ("by-run", "mixed", Some("r1")),
        ("by-parent", "single", None),
        ("nested", "by-run", None),
        ("app", "single", None),
        ("ambiguous", "mixed", None),
    ] {
        thread(&db, child, json!({}));
        item(
            &db,
            child,
            0,
            json!({"id":child,"type":"assistant_message","text":"work"}),
        );
        let origin = if child == "app" {
            "app_owned"
        } else {
            "provider_native"
        };
        db.execute(
            "INSERT INTO orchestration_v2_projection_subagents VALUES(?1,?2,?3,?1,?4)",
            params![child, parent, run, origin],
        )
        .unwrap();
    }
    db.execute(
        "INSERT INTO orchestration_v2_projection_runs VALUES('r1','mixed','p2','{}')",
        [],
    )
    .unwrap();
    drop(db);

    let link = |harness, id: &str| Some((harness, id.to_owned()));
    let codex = link(Harness::Codex, "codex-session");
    let claude = link(Harness::ClaudeCode, "claude-session");
    let mixed = links(dir.path(), "mixed");
    let found: Vec<_> = mixed.iter().map(|(_, link)| link.clone()).collect();
    assert_eq!(
        found,
        [
            None,
            codex,
            claude.clone(),
            None,
            None,
            None,
            None,
            None,
            claude.clone()
        ],
        "{mixed:?}"
    );
    let work = |thread: &str| links(dir.path(), thread)[1].1.clone();
    assert_eq!(work("single"), link(Harness::Pi, "pi-session"));
    assert_eq!(work("by-run"), claude);
    assert_eq!(work("by-parent"), link(Harness::Pi, "pi-session"));
    assert_eq!(work("nested"), claude);
    assert_eq!(work("app"), None);
    assert_eq!(work("ambiguous"), None);
}

#[test]
fn work_of_an_unidentified_provider_is_never_credited_to_another_session() {
    let dir = tempdir().unwrap();
    let db = database(dir.path(), "userdata/statev2.sqlite");
    modern(&db);
    providers(&db);
    db.execute_batch(
        "INSERT INTO orchestration_v2_projection_runs VALUES('run','main','known','{}');",
    )
    .unwrap();
    thread(&db, "main", json!({}));
    provider(&db, "known", "main", "codex", "codex-session", "strong");
    provider(&db, "vague", "main", "claudeAgent", "guess", "weak");
    let reply = |id: &str, provider: &str| json!({"id":id,"type":"assistant_message","text":"hi","providerThreadId":provider});
    item(&db, "main", 0, reply("a", "known"));
    item(&db, "main", 1, reply("b", "vague"));
    // T3 files a subagent call under the child's provider thread. Its run names the parent's.
    item(&db, "main", 2, reply("c", "child-thread"));
    item(
        &db,
        "main",
        3,
        json!({"id":"d","type":"error","failure":{"message":"lost"},"providerThreadId":"known"}),
    );
    let usage = json!({"providerThreadId":"vague","completedAt":END,"turnTokenUsage":{"usageStatus":"complete","inputTokens":1,"outputTokens":1}});
    db.execute(
        "INSERT INTO orchestration_v2_projection_provider_turns VALUES('main',0,'t',?)",
        [usage.to_string()],
    )
    .unwrap();
    thread(&db, "muse", json!({}));
    provider(&db, "m", "muse", "muse", "muse-session", "strong");
    item(&db, "muse", 0, reply("e", "m"));
    // Rows that name nothing cannot be placed when one provider is unidentified.
    thread(&db, "unplaced", json!({}));
    provider(&db, "k2", "unplaced", "codex", "codex-2", "strong");
    provider(&db, "v2", "unplaced", "codex", "", "strong");
    item(
        &db,
        "unplaced",
        0,
        json!({"id":"f","type":"user_message","text":"ask"}),
    );
    db.execute(
        "UPDATE orchestration_v2_projection_turn_items SET run_id=NULL WHERE thread_id='unplaced'",
        [],
    )
    .unwrap();
    drop(db);
    let found = |thread: &str| {
        links(dir.path(), thread)
            .into_iter()
            .map(|(_, link)| link.map(|(_, id)| id).unwrap_or_default())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        found("main"),
        ["", "codex-session", "", "codex-session", "", ""]
    );
    assert_eq!(found("muse"), ["", "muse-session"]);
    assert_eq!(found("unplaced"), ["", ""]);
}
