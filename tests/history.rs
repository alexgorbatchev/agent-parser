//! Synthetic archives covering the native layouts and record shapes in Agent History.
use agent_parser::*;
use rusqlite::Connection;
use std::{
    fs,
    path::{Path, PathBuf},
};
use tempfile::tempdir;

fn file(home: &Path, relative: &str, data: impl AsRef<[u8]>) -> PathBuf {
    let path = home.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, data).unwrap();
    path
}
fn archive(home: &Path) -> Discovery {
    discover_archive(
        &DiscoverOptions {
            home: home.into(),
            ..Default::default()
        },
        || false,
    )
}
fn sources(home: &Path) -> Vec<SessionSource> {
    let d = archive(home);
    assert!(d.errors.is_empty(), "{:?}", d.errors);
    d.sources
}
fn get<'a>(sources: &'a [SessionSource], id: &str) -> &'a SessionSource {
    sources
        .iter()
        .find(|s| s.session_id == id)
        .unwrap_or_else(|| panic!("missing {id}: {sources:?}"))
}
fn events(source: &SessionSource) -> Vec<ParsedEvent> {
    let mut out = vec![];
    visit_session_events(source, |e| {
        out.push(e);
        true
    })
    .unwrap();
    out
}
fn kinds(events: &[ParsedEvent]) -> Vec<&str> {
    events.iter().map(|e| e.event_type.as_str()).collect()
}
fn compressed(s: &str) -> Vec<u8> {
    zstd::stream::encode_all(s.as_bytes(), 1).unwrap()
}

#[test]
fn archive_requires_an_explicit_home_and_recognizes_all_harnesses() {
    assert_eq!(Harness::ALL.len(), 13);
    for h in Harness::ALL {
        assert_eq!(h.to_string().parse::<Harness>().unwrap(), h);
    }
    assert_eq!(
        discover_archive(&Default::default(), || false).errors.len(),
        1
    );
    let dir = tempdir().unwrap();
    let found = discover_archive(
        &DiscoverOptions {
            home: dir.path().into(),
            ..Default::default()
        },
        || true,
    );
    assert!(
        matches!(&found.errors[..],[Error::Io(e)] if e.kind()==std::io::ErrorKind::Interrupted)
    );
}

#[test]
fn cursor_nested_flat_and_child_streams() {
    let dir = tempdir().unwrap();
    let root = dir.path().join(".cursor/projects/work/agent-transcripts");
    file(
        &root,
        "parent/parent.jsonl",
        r#"{"role":"user","message":{"content":[{"type":"text","text":"<local>ignore</local>"},{"type":"text","text":"<user_query>\nhello\n</user_query>"}]}}
{"role":"assistant","message":{"model":"m","id":"a","content":[{"type":"text","text":"checking"}]}}
{"role":"assistant","message":{"content":[{"type":"tool_use","id":"q","name":"AskUserQuestion","input":{"question":"Proceed?"}}]}}
{"role":"user","message":{"content":[{"type":"tool_result","tool_use_id":"q","content":"yes","is_error":false}]}}
"#,
    );
    file(
        &root,
        "parent/subagents/child.jsonl",
        r#"{"role":"assistant","message":"done"}"#,
    );
    file(
        &root,
        "flat.jsonl",
        "\n{\"role\":\"user\",\"message\":\"keep\"}\nmalformed",
    );
    file(&root, "other/unrelated/deep.jsonl", "");
    let found = sources(dir.path());
    assert_eq!(found.len(), 3);
    let child = get(&found, "child");
    assert!(child.subagent);
    assert_eq!(child.parent_session_id, "parent");
    assert_eq!(kinds(&events(child)), ["agent_message"]);
    let e = events(get(&found, "parent"));
    assert_eq!(
        kinds(&e),
        [
            "turn_start",
            "agent_message",
            "question_prompt",
            "tool_result"
        ]
    );
    assert_eq!(e[0].data.last_prompt.as_deref(), Some("hello"));
    assert_eq!(e[1].data.message_uuid.as_deref(), Some("a"));
    assert_eq!(e[2].data.tool_call_id, e[3].data.tool_call_id);
    let flat = get(&found, "flat");
    let mut count = 0;
    visit_session_events(flat, |_| {
        count += 1;
        false
    })
    .unwrap();
    assert_eq!(count, 1);
    assert!(visit_session_events(flat, |_| true).is_err());
    assert!(parse_cursor_line(br#"{"role":42}"#).is_err());
    assert!(parse_cursor_line(b" ").unwrap().is_empty());
}

#[test]
fn copilot_yaml_and_events_without_duplicating_embedded_calls() {
    let dir = tempdir().unwrap();
    let root = dir.path().join(".copilot/session-state");
    file(
        &root,
        "open/workspace.yaml",
        "cwd: '/repo: demo'\nbranch: main\n",
    );
    file(&root, "empty/workspace.yaml", "cwd: /empty\n");
    file(
        &root,
        "open/events.jsonl",
        r#"{"type":"session.start","timestamp":"2026-01-01T00:00:00Z","data":{"selectedModel":"m","context":{"cwd":"/start","branch":"b"}}}
{"id":"u","type":"user.message","data":{"content":"help","transformedContent":"hidden"}}
{"type":"assistant.message","data":{"messageId":"a","model":"m","content":"working","toolRequests":[{"toolCallId":"c"}]}}
{"type":"assistant.message","data":{"content":""}}
{"type":"tool.execution_start","data":{"toolName":"read","toolCallId":"c","arguments":{"path":"file"}}}
{"type":"tool.execution_complete","data":{"toolCallId":"c","success":true,"result":{"content":"ok"}}}
{"type":"session.error","data":{"message":"offline"}}
{"type":"session.idle"}
"#,
    );
    let found = sources(dir.path());
    assert_eq!(found.len(), 2);
    assert!(events(get(&found, "empty")).is_empty());
    let e = events(get(&found, "open"));
    assert_eq!(
        kinds(&e),
        [
            "run_started",
            "turn_start",
            "agent_message",
            "tool_call",
            "tool_result",
            "error"
        ]
    );
    assert_eq!(e[0].cwd, "/start");
    assert_eq!(e[1].cwd, "/repo: demo");
    assert_eq!(e[1].git_branch, "main");
    assert_eq!(e[1].data.content.as_deref(), Some("help"));
    assert_eq!(e[4].data.tool_output.as_deref(), Some("ok"));
    assert_eq!(e[4].data.is_error, Some(false));
    assert!(parse_copilot_line(br#"{"type":"user.message","data":{"content":[]}}"#).is_err());
    file(&root, "open/workspace.yaml", "cwd: [");
    let d = archive(dir.path());
    assert_eq!(d.errors.len(), 1);
    assert_eq!(d.sources.len(), 2);
    assert_eq!(get(&d.sources, "open").cwd, Path::new("/start"));
}

#[test]
fn grok_matches_update_runs_by_prompt_number_or_unambiguous_position() {
    let dir = tempdir().unwrap();
    let root = dir.path().join(".grok/sessions/%2Ftmp%2Frepo");
    file(
        &root,
        "one/summary.json",
        r#"{"info":{"id":"g","cwd":"/work"},"session_kind":"subagent"}"#,
    );
    file(
        &root,
        "one/chat_history.jsonl",
        r#"{"type":"user","prompt_index":1,"content":[{"type":"text","text":"<user_query>first</user_query>"}]}
{"type":"assistant","model_id":"m","content":"answer","tool_calls":[{"name":"read","id":"c","arguments":"{\"path\":\"f\"}"}]}
{"type":"tool_result","tool_call_id":"c","content":"ok"}
{"type":"user","prompt_index":3,"content":"third"}
{"type":"backend_tool_call","id":"b","kind":"search"}
"#,
    );
    file(
        &root,
        "one/updates.jsonl",
        r#"{"timestamp":100,"params":{"update":{"sessionUpdate":"user_message_chunk","_meta":{"promptIndex":1}}}}
{"timestamp":101,"params":{"update":{"sessionUpdate":"user_message_chunk","_meta":{"promptIndex":1}}}}
{"timestamp":103,"params":{"update":{"sessionUpdate":"user_message_chunk","_meta":{"promptIndex":3}}}}
"#,
    );
    file(
        &root,
        "old/chat_history.jsonl",
        r#"{"type":"user","content":"a"}
{"type":"assistant","content":"b"}
{"type":"user","content":"c"}"#,
    );
    let old = file(
        &root,
        "old/updates.jsonl",
        r#"{"timestamp":1234567890123,"params":{"update":{"sessionUpdate":"user_message_chunk"}}}
{"timestamp":1,"params":{"update":{"sessionUpdate":"user_message_chunk"}}}
{}
{"timestamp":"2026-01-01T00:00:00Z","params":{"update":{"sessionUpdate":"user_message_chunk"}}}
"#,
    );
    let found = sources(dir.path());
    let g = get(&found, "g");
    assert!(g.subagent);
    let e = events(g);
    assert_eq!(
        kinds(&e),
        [
            "turn_start",
            "agent_message",
            "tool_call",
            "tool_result",
            "turn_start",
            "tool_call"
        ]
    );
    assert_eq!(e[0].timestamp, 100000);
    assert_eq!(e[4].timestamp, 103000);
    assert_eq!(e[2].data.tool_input.as_ref().unwrap()["path"], "f");
    assert_eq!(e[3].data.tool_call_id.as_deref(), Some("c"));
    let legacy = get(&found, "old");
    assert_eq!(legacy.cwd, Path::new("/tmp/repo"));
    let e = events(legacy);
    assert_eq!(e[0].timestamp, 1234567890123);
    assert_eq!(e[2].timestamp, 1767225600000);
    fs::write(
        old,
        r#"{"timestamp":1,"params":{"update":{"sessionUpdate":"user_message_chunk"}}}"#,
    )
    .unwrap();
    assert_eq!(events(legacy)[0].timestamp, 0);
    assert!(parse_grok_line(br#"{"type":"user","timestamp":"bad"}"#).is_err());
}

#[test]
fn grokbot_streams_per_agent_in_sequence_order_without_writing() {
    let dir = tempdir().unwrap();
    let path = file(dir.path(), "sand-data/search-index.db", "");
    Connection::open(&path).unwrap().execute_batch("CREATE TABLE messages(id TEXT,agent_id TEXT,role TEXT,body TEXT,timestamp_ms INTEGER,seq INTEGER);
    INSERT INTO messages VALUES ('a','bot','assistant','reply',100,2),('b','bot','user','ask',102,1),('c','bot','user','later',101,NULL),('d','bot','system','hidden',104,3),('e','other','user','private',4,1),('f','../bad','user','bad',1,1),('g','bad','user',NULL,1,1);").unwrap();
    let before = fs::read(&path).unwrap();
    let found = sources(dir.path());
    assert_eq!(found.len(), 2);
    let bot = get(&found, "bot");
    assert_eq!(bot.modified_at, 104);
    let e = events(bot);
    assert_eq!(kinds(&e), ["turn_start", "agent_message", "turn_start"]);
    assert_eq!(e[0].data.content.as_deref(), Some("ask"));
    assert_eq!(e[2].timestamp, 101);
    visit_session_events(bot, |_| false).unwrap();
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[test]
fn dsh_chooses_newest_generation_and_streams_concatenated_frames() {
    let dir = tempdir().unwrap();
    let root = dir.path().join(".dsh/sessions/--work--");
    let header = r#"{"type":"session","id":"child","createdAt":1000,"cwd":"/work","origin":"subagent","parentSession":"p"}
{"type":"user/message","time":1200,"data":{"source":{"kind":"runtime-context"},"content":[{"type":"text","text":"ignore"}]}}
"#;
    let body = r#"{"type":"session/title","data":{"title":"work"}}
{"type":"user/message","time":1300,"data":{"source":{"kind":"user-question-reply","callId":"q"},"content":[{"type":"text","text":"yes"}]}}
{"type":"assistant/attempt"}
{"type":"tool/call"}
{"type":"assistant/message","data":{"message":{"source":{"model":"deep"},"content":[{"type":"reasoning","text":"think"},{"type":"tool-call","name":"read","id":"t","arguments":"{}"},{"type":"text","text":"done"}]}}}
{"type":"tool/result","data":{"callId":"t","message":{"content":[{"type":"text","text":"result"}]}}}
"#;
    file(&root, "child/session.jsonl", "obsolete");
    file(&root, "child/session.v1.jsonl", "obsolete");
    file(&root, "child/session.v05.jsonl", "invalid");
    file(
        &root,
        "child/session.v4.jsonl.zstd",
        [compressed(header), compressed(body)].concat(),
    );
    file(&root, "idle/session.jsonl", header);
    file(
        &root,
        "other/session.jsonl",
        format!("{}{}", header.replace("child", "other"), body),
    );
    let found = sources(dir.path());
    assert_eq!(found.len(), 2);
    let s = get(&found, "child");
    assert!(s.subagent);
    assert_eq!(s.parent_session_id, "p");
    let e = events(s);
    assert_eq!(
        kinds(&e),
        [
            "run_started",
            "title_change",
            "turn_start",
            "thinking",
            "tool_call",
            "agent_message",
            "tool_result"
        ]
    );
    assert_eq!(e[2].data.content.as_deref(), Some("yes"));
    assert_eq!(e[2].data.tool_call_id.as_deref(), Some("q"));
    assert_eq!(e[4].data.model.as_deref(), Some("deep"));
    assert_eq!(e[6].data.tool_call_id.as_deref(), Some("t"));
    assert_eq!(e[6].data.tool_output.as_deref(), Some("result"));
    file(&root, "broken/session.jsonl", "{}");
    assert_eq!(archive(dir.path()).errors.len(), 1);
}

#[test]
fn muse_side_chat_cuts_only_inherited_prefix_and_keeps_media() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("agents/agent-demo/sessions");
    file(
        &root,
        "side.jsonl",
        r#"{"type":"session_header","session_id":"side"}
{"type":"item","source":"runtime.chats","item":{"type":"message","role":"user","text":"copied"}}
{"type":"item","source":"runtime.side_chat","created_at":"2026-01-01T00:00:00Z","item":{"type":"message","role":"developer","text":"side chat"}}
{"type":"item","source":"runtime.chats","item":{"type":"message_parts","role":"user","parts":[{"type":"file_ref","path":"image.jpeg"},{"type":"text","text":"new"}]}}
{"type":"item","item":{"type":"thinking","thinking":"thought"}}
{"type":"item","item":{"type":"commentary_text","text":"running"}}
{"type":"item","item":{"type":"function_call","id":"c","name":"read","arguments":"{}"}}
{"type":"item","item":{"type":"function_call_output","call_id":"c","output":"ok"}}
{"type":"compaction_checkpoint","summary":"short"}
"#,
    );
    file(
        &root,
        "main.jsonl",
        r#"{"type":"session_header"}
{"type":"item","source":"runtime.onboarding","item":{"type":"message","role":"user","text":"onboarding"}}
{"type":"item","source":"runtime.side_chat_main","item":{"type":"message","role":"user","text":"primary"}}"#,
    );
    file(
        &root,
        "worker.jsonl",
        r#"{"type":"session_header"}
{"type":"item","source":"runtime.chats","item":{"type":"message","role":"user","text":"[Subagent Context] You are running as a subagent now"}}"#,
    );
    let found = sources(dir.path());
    assert!(get(&found, "worker").subagent);
    let main = get(&found, "main");
    assert!(!main.subagent && !main.is_fork);
    assert_eq!(kinds(&events(main)), ["run_started", "turn_start"]);
    let side = get(&found, "side");
    assert!(side.is_fork && !side.subagent);
    let e = events(side);
    assert_eq!(
        kinds(&e),
        [
            "run_started",
            "turn_start",
            "thinking",
            "agent_message",
            "tool_call",
            "tool_result",
            "compaction"
        ]
    );
    assert_eq!(e[1].data.images[0].url, "image.jpeg");
    assert_eq!(e[1].data.content.as_deref(), Some("new"));
    file(&root, "broken.jsonl", "{}");
    assert_eq!(archive(dir.path()).errors.len(), 1);
}

#[test]
fn gemini_resolves_edits_rewinds_checkpoints_and_shared_logs() {
    let dir = tempdir().unwrap();
    let root = dir.path().join(".gemini");
    file(
        &root,
        "projects.json",
        r#"{"projects":{"/repo":"project"}}"#,
    );
    file(
        &root,
        "tmp/project/chats/session-main.json",
        r#"{"sessionId":"obsolete","messages":[]}"#,
    );
    file(
        &root,
        "tmp/project/chats/session-main.jsonl",
        r#"{"sessionId":"old","projectHash":"p","messages":[{"id":"old","type":"user","content":"obsolete"}]}
{"$set":{"sessionId":"parent","messages":[{"id":"1","type":"user","timestamp":"2026-01-01T00:00:00Z","content":[{"text":"<session_context>ignore"},{"text":"hello"},{"inlineData":{"mimeType":"image/png","data":"AA=="}}]}]}}
{"id":"discard","type":"user","content":"rewind"}
{"id":"also-discard","type":"gemini","content":"stale"}
{"$rewindTo":"discard"}
{"id":"2","type":"gemini","content":"partial"}
{"id":"2","type":"gemini","model":"m","content":[{"text":"thought","thought":true},{"functionCall":{"id":"c","name":"read","args":{"path":"file"}}},{"text":"ans"},{"text":"wer"}],"toolCalls":[{"id":"c","name":"read","args":{},"status":"success","result":"ok"}],"tokens":{"input":9,"cached":2,"output":4,"thoughts":3,"total":16}}
{"id":"3","type":"info","content":"noise"}
"#,
    );
    file(
        &root,
        "tmp/project/chats/parent/child.jsonl",
        r#"{"id":"1","type":"user","content":"child task"}
{"$rewindTo":"missing"}
{"id":"2","type":"gemini","content":[{"functionResponse":{"id":"tc","response":{"message":"done"}}}],"toolCalls":[{"id":"new","name":"read","args":{}}]}"#,
    );
    file(
        &root,
        "tmp/project/logs.json",
        r#"[{"sessionId":"parent","type":"user","message":"duplicate"},{"sessionId":"log","type":"user","message":"only"},{"sessionId":"next","type":"user","message":"second"}]"#,
    );
    file(&root, "tmp/other/.project_root", "/other\n");
    file(
        &root,
        "tmp/other/chats/session-old.json",
        r#"{"sessionId":"old","messages":[{"type":"user","content":"earlier"},{"type":"gemini","content":"legacy"}]}"#,
    );
    let found = sources(dir.path());
    assert_eq!(found.len(), 5);
    let parent = get(&found, "parent");
    assert_eq!(parent.cwd, Path::new("/repo"));
    let e = events(parent);
    assert_eq!(
        kinds(&e),
        [
            "turn_start",
            "thinking",
            "tool_call",
            "agent_message",
            "tool_result",
            "usage"
        ]
    );
    assert_eq!(e[0].data.last_prompt.as_deref(), Some("hello"));
    assert_eq!(e[0].data.images[0].data, "AA==");
    assert_eq!(e[3].data.content.as_deref(), Some("answer"));
    let usage = e[5].data.usage.as_ref().unwrap();
    assert_eq!(
        (
            usage.input,
            usage.output,
            usage.cache_read,
            usage.reasoning,
            usage.total
        ),
        (9, 4, 2, 3, 16)
    );
    let child = get(&found, "child");
    assert!(child.subagent);
    assert_eq!(child.parent_session_id, "parent");
    assert_eq!(kinds(&events(child)), ["tool_result", "tool_call"]);
    let old = get(&found, "old");
    assert_eq!(old.cwd, Path::new("/other"));
    assert_eq!(kinds(&events(old)), ["turn_start", "agent_message"]);
    let log = events(get(&found, "log"));
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].data.last_prompt.as_deref(), Some("only"));
    visit_session_events(parent, |_| false).unwrap();
    file(&root, "tmp/other/chats/session-old.jsonl", "{}");
    let partial = archive(dir.path());
    assert_eq!(partial.errors.len(), 1);
    assert_eq!(partial.sources.len(), 5);
    file(&root, "tmp/other/chats/session-old.json", "[]");
    assert!(visit_session_events(old, |_| true).is_err());
}

#[test]
fn codex_archives_deduplicate_twins_and_apply_explicit_history_ordinals() {
    let dir = tempdir().unwrap();
    let root = dir.path().join(".codex");
    let path = "archived_sessions/2026/01/01/rollout-2026-01-01T00-00-00-file.jsonl.zst";
    let records = r#"{"ordinal":1,"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"inherited"}]}}
{"ordinal":2,"type":"response_item","payload":{"role":"user","content":[{"type":"input_text","text":"own"}]}}
"#;
    let header = r#"{"type":"session_meta","payload":{"id":"child","cwd":"/repo","git":{"branch":"topic"},"source":{"subagent":{"thread_spawn":{"parent_thread_id":"parent"}}},"subagent_history_start_ordinal":2}}
"#;
    assert_eq!(
        codex_activity_timestamp(br#"{"type":"response_item","timestamp":"2026-01-01T00:00:00Z","payload":{"role":"user"}}"#).unwrap(),
        Some(1_767_225_600_000)
    );
    let archived = file(&root, path, compressed(&format!("{header}{records}")));
    let info = parse_codex_rollout_path(archived.to_str().unwrap()).unwrap();
    assert_eq!(info.year, "2026");
    assert_eq!(info.session_id, "file");
    let fork = r#"{"type":"session.start","payload":{"session_id":"fork","forked_from_id":"p","forked_from_ordinal_exclusive":2}}
"#;
    file(&root, "sessions/renamed.jsonl", format!("{fork}{records}"));
    file(&root, "sessions/renamed.jsonl.zst", "unused");
    let found = sources(dir.path());
    assert_eq!(found.len(), 2);
    let child = get(&found, "child");
    assert!(child.subagent && child.archived && !child.is_fork);
    assert_eq!(child.parent_session_id, "parent");
    assert_eq!(child.git_branch, "topic");
    let branch = get(&found, "fork");
    assert!(branch.is_fork && !branch.archived && !branch.subagent);
    assert_eq!(branch.parent_session_id, "p");
    for s in [child, branch] {
        let e = events(s);
        assert_eq!(kinds(&e), ["run_started", "turn_start"]);
        assert_eq!(e[1].data.last_prompt.as_deref(), Some("own"));
    }
}

#[test]
fn claude_and_pi_forks_filter_replayed_context_and_retain_native_entries() {
    let dir = tempdir().unwrap();
    let root = dir.path().join(".claude/projects/work");
    file(
        &root,
        "p.jsonl",
        r#"{"type":"assistant","timestamp":"2026-01-01T00:00:00Z","message":{"content":[{"type":"tool_use","id":"spawn","name":"Agent","input":{}}]}}"#,
    );
    file(
        &root,
        "p/subagents/agent-c.meta.json",
        r#"{"isFork":true,"toolUseId":"spawn"}"#,
    );
    file(
        &root,
        "p/subagents/agent-c.jsonl",
        r#"{"type":"user","timestamp":"2025-12-31T00:00:00Z","message":{"role":"user","content":"copied"}}
{"type":"user","timestamp":"2026-01-01T00:00:01Z","message":{"role":"user","content":"own"}}"#,
    );
    file(
        &root,
        "agent-legacy.jsonl",
        r#"{"type":"progress","sessionId":"p"}
{"type":"user","cwd":"/project","gitBranch":"main","message":{"role":"user","content":"old"}}"#,
    );
    file(
        &root,
        "ref.jsonl",
        r#"{"type":"fork-context-ref","parentSessionId":"p"}
{"type":"user","timestamp":"2025-12-31T00:00:00Z","message":{"role":"user","content":"kept"}}"#,
    );
    file(
        dir.path(),
        ".pi/agent/sessions/repo/renamed.jsonl",
        r#"{"type":"session","id":"pi","cwd":"/repo","timestamp":"2026-01-01T00:00:00Z","parentSession":"/archive/original.jsonl"}
{"type":"message","timestamp":"2025-12-30T00:00:00Z","message":{"role":"user","content":"copied"}}
{"type":"message","timestamp":"2026-01-02T00:00:00Z","message":{"role":"user","content":"own"}}
{"type":"message","id":"bash","message":{"role":"bashExecution","command":"echo ok","output":"ok","exitCode":0}}
{"type":"custom_message","content":[{"type":"text","text":"notice"}]}"#,
    );
    let found = sources(dir.path());
    let legacy = get(&found, "agent-legacy");
    assert_eq!(legacy.parent_session_id, "p");
    assert_eq!(legacy.cwd, Path::new("/project"));
    let reference = get(&found, "ref");
    assert!(reference.is_fork);
    assert_eq!(kinds(&events(reference)), ["run_started", "turn_start"]);
    let child = events(get(&found, "agent-c"));
    assert_eq!(kinds(&child), ["run_started", "turn_start"]);
    assert_eq!(child[1].data.last_prompt.as_deref(), Some("own"));
    let pi = get(&found, "pi");
    assert!(pi.is_fork);
    assert_eq!(pi.parent_session_id, "original");
    let e = events(pi);
    assert_eq!(
        kinds(&e),
        [
            "run_started",
            "turn_start",
            "tool_call",
            "tool_result",
            "custom_message"
        ]
    );
    assert_eq!(e[3].data.is_error, Some(false));
    for shell in &e[2..4] {
        assert_eq!(shell.data.role.as_deref(), Some("user"));
    }
}

#[test]
fn antigravity_preserves_metadata_and_correlates_typed_results() {
    let dir = tempdir().unwrap();
    let root = dir.path().join(".gemini/antigravity-cli");
    for id in ["recent", "cached", "legacy", "archived"] {
        file(
            &root,
            &format!("brain/{id}/.system_generated/logs/transcript.jsonl"),
            r#"{"type":"USER_INPUT","source":"SYSTEM","content":"context"}
{"type":"USER_INPUT","source":"USER_EXPLICIT","content":"<USER_REQUEST>task</USER_REQUEST>more"}
{"type":"PLANNER_RESPONSE","tool_calls":[{"id":"call","name":"view_file","args":{}}]}
{"type":"VIEW_FILE","source":"MODEL","content":"result"}
{"type":"FUTURE_STEP","source":"MODEL","content":"preserve"}
"#,
        );
    }
    file(
        &root,
        "cache/conversation_metadata.json",
        r#"{"conversations":{"cached":{"summary":{"WorkspaceURIs":["file:///tmp","file:///a%20b"]}}}}"#,
    );
    file(
        &root,
        "cache/last_conversations.json",
        r#"{"/latest":"recent"}"#,
    );
    file(&root, "conversations/legacy.meta", r#"{"cwd":"/legacy"}"#);
    let path = root.join("conversation_summaries.db");
    Connection::open(&path).unwrap().execute_batch(r#"CREATE TABLE conversation_summaries(conversation_id TEXT,title TEXT,workspace_uris TEXT,parent_conversation_id TEXT);
    INSERT INTO conversation_summaries VALUES ('recent','t','file:///old',NULL),('archived','a','["file:///repo"]','recent');
    CREATE TABLE conversations_fts(conversation_id TEXT,archived TEXT);
    INSERT INTO conversations_fts VALUES ('archived','true'),('cached','1');"#).unwrap();
    let before = fs::read(&path).unwrap();
    let found = sources(dir.path());
    assert_eq!(get(&found, "recent").cwd, Path::new("/latest"));
    assert_eq!(get(&found, "cached").cwd, Path::new("/a b"));
    assert_eq!(get(&found, "legacy").cwd, Path::new("/legacy"));
    let s = get(&found, "archived");
    assert!(s.archived && s.subagent);
    assert_eq!(s.parent_session_id, "recent");
    let e = events(s);
    assert_eq!(
        kinds(&e),
        ["turn_start", "tool_call", "tool_result", "model_step"]
    );
    assert_eq!(e[0].data.last_prompt.as_deref(), Some("task"));
    assert_eq!(
        e[0].data.content.as_deref(),
        Some("<USER_REQUEST>task</USER_REQUEST>more")
    );
    assert_eq!(e[2].data.tool_call_id.as_deref(), Some("call"));
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[test]
fn opencode_migration_uses_only_complete_table_pairs_and_preserves_native_order() {
    let dir = tempdir().unwrap();
    let path = file(dir.path(), ".local/share/opencode/opencode.db", "");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(r#"CREATE TABLE session(id TEXT,directory TEXT,parent_id TEXT,title TEXT,time_created INTEGER,time_updated INTEGER);
    INSERT INTO session VALUES ('old','/repo',NULL,'old',1,2);
    CREATE TABLE message(id TEXT,session_id TEXT,time_created INTEGER,data TEXT);
    CREATE TABLE part(id TEXT,message_id TEXT,session_id TEXT,time_created INTEGER,data TEXT);
    INSERT INTO message VALUES ('u','old',2,'{"role":"user"}');
    INSERT INTO part VALUES ('1','u','old',2,'{"type":"text","text":"context","synthetic":true}'),('2','u','old',2,'{"type":"text","text":"prompt"}'),('3','u','old',2,'{"type":"text","text":"skip","ignored":true}');
    INSERT INTO message VALUES ('summary','old',3,'{"role":"assistant","summary":true}');
    INSERT INTO part VALUES ('4','summary','old',3,'{"type":"text","text":"summary"}');
    CREATE TABLE session_v2(id TEXT,directory TEXT,parent_id TEXT,title TEXT,time_created INTEGER,time_updated INTEGER,time_archived INTEGER);
    INSERT INTO session_v2 VALUES ('new','/repo',NULL,NULL,1,3,5),('kid','/repo','new','child',2,4,NULL);"#).unwrap();
    let found = sources(dir.path());
    assert_eq!(found.len(), 1);
    assert_eq!(
        events(get(&found, "old"))[1].data.last_prompt.as_deref(),
        Some("prompt")
    );
    assert_eq!(
        kinds(&events(get(&found, "old"))),
        ["run_started", "turn_start", "compaction"]
    );
    conn.execute_batch(r#"CREATE TABLE session_message(id TEXT,session_id TEXT,type TEXT,seq INTEGER,time_created INTEGER,data TEXT);
    INSERT INTO session_message VALUES
    ('z','new','user',4,9,'{"time":{"created":900},"text":"ask","files":[{"uri":"file:///photo","mime":"image/png"}]}'),
    ('y','new','system',5,8,'{"text":"ignore"}'),
    ('summary','new','compaction',8,6,'{"status":"completed","summary":"compacted"}'),
    ('a','new','assistant',7,7,'{"time":{"created":700},"model":{"id":"answering","providerID":"p"},"content":[{"type":"reasoning","text":"thinking"},{"type":"text","text":"answer"},{"type":"tool","name":"read","id":"t","state":{"status":"completed","input":{"path":"a"},"content":[{"type":"text","text":"ok"},{"type":"file","mime":"image/png","uri":"data:image/png;base64,AA=="}]}},{"type":"tool","name":"fail","id":"t2","state":{"status":"error","error":{"message":"failed"}}},"stray"]}');"#).unwrap();
    drop(conn);
    let before = fs::read(&path).unwrap();
    let found = sources(dir.path());
    assert_eq!(found.len(), 2);
    let s = get(&found, "new");
    assert!(s.archived);
    let e = events(s);
    assert_eq!(
        &kinds(&e)[..8],
        [
            "run_started",
            "turn_start",
            "thinking",
            "agent_message",
            "tool_call",
            "tool_result",
            "tool_call",
            "tool_result"
        ]
    );
    let summary = e.last().unwrap();
    assert_eq!(summary.event_type, "compaction");
    assert_eq!(summary.data.content.as_deref(), Some("compacted"));
    assert_eq!(e[1].timestamp, 900);
    assert_eq!(e[1].data.images[0].url, "file:///photo");
    assert_eq!(e[3].data.model.as_deref(), Some("answering"));
    assert_eq!(e[5].data.tool_output.as_deref(), Some("ok"));
    assert_eq!(e[5].data.images[0].media_type, "image/png");
    assert_eq!(e[7].data.is_error, Some(true));
    let db = OpencodeDb::open(&path).unwrap();
    assert_eq!(db.get_child_sessions("new").unwrap()[0].id, "kid");
    assert_eq!(db.get_messages("new").unwrap()[0].id, "z");
    assert_eq!(db.get_parts("new").unwrap().len(), 5);
    assert_eq!(db.get_parts_by_message("a").unwrap().len(), 4);
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[test]
fn native_blocks_preserve_order_and_context_is_not_a_prompt() {
    let cursor=parse_cursor_line(br#"{"role":"assistant","message":{"content":[{"type":"text","text":"working"},{"type":"tool_use","id":"t","name":"read","input":{}},{"type":"thinking","thinking":"hm"},{"type":"image","data":"AA==","mimeType":"image/png"}]}}"#).unwrap();
    assert_eq!(
        kinds(&cursor),
        ["agent_message", "tool_call", "thinking", "agent_message"]
    );
    assert_eq!(cursor[3].data.images[0].data, "AA==");
    assert!(parse_agy_line(br#"{"type":"USER_INPUT","source":"USER_EXPLICIT","content":"<context>hidden</context>"}"#).unwrap().is_empty());
    assert_eq!(
        agy_activity_timestamp(
            br#"{"type":"USER_INPUT","source":"SYSTEM","created_at":"2026-01-01T00:00:00Z"}"#
        )
        .unwrap(),
        None
    );
    assert_eq!(agy_activity_timestamp(br#"{"type":"VIEW_FILE","source":"MODEL","content":"file","created_at":"2026-01-01T00:00:00Z"}"#).unwrap(), Some(1767225600000));
}

#[test]
fn gemini_replays_replacements_in_original_order_even_across_checkpoint_offsets() {
    let dir = tempdir().unwrap();
    file(
        dir.path(),
        ".gemini/tmp/project/chats/session-edits.jsonl",
        r#"{"sessionId":"edit","projectHash":"p"}
{"$set":{"messages":[{"id":"a","type":"user","content":"one"},{"id":"b","type":"gemini","content":"two"},{"id":"c","type":"user","content":"three"},{"id":"d","type":"gemini","content":"four"}]}}
{"id":"b","type":"gemini","content":"updated"}
{"id":"e","type":"user","content":"five"}
"#,
    );
    let e = events(&sources(dir.path())[0]);
    assert_eq!(
        e.iter()
            .filter_map(|e| e.data.content.as_deref())
            .collect::<Vec<_>>(),
        ["one", "updated", "three", "four", "five"]
    );
}

#[test]
fn codex_context_is_filtered_per_block_without_hiding_user_media_or_markdown() {
    let e=parse_codex_line(br##"{"type":"response_item","payload":{"role":"user","content":[{"type":"input_text","text":"<environment_context>cwd</environment_context>"},{"type":"input_text","text":"# Review this"},{"type":"input_image","image_url":"file:///img.png"}]}}"##).unwrap();
    assert_eq!(e[0].data.last_prompt.as_deref(), Some("# Review this"));
    assert_eq!(e[0].data.images[0].url, "file:///img.png");
    assert!(parse_codex_line(br#"{"type":"response_item","payload":{"role":"user","content":[{"type":"input_text","text":"<system>ignore</system>"}]}}"#).unwrap().is_empty());
}

#[test]
fn incomplete_exports_do_not_hide_readable_transcripts() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let rollout = ".codex/archived_sessions/rollout-2026-01-01T00-00-00-file.jsonl";
    file(root, rollout, "");
    file(
        root,
        &format!("{rollout}.zst"),
        compressed(r#"{"type":"session_meta","payload":{"id":"codex"}}"#),
    );
    let logs = root.join(".gemini/antigravity-cli/brain/agy/.system_generated/logs");
    file(&logs, "transcript_full.jsonl", "");
    file(
        &logs,
        "transcript.jsonl",
        r#"{"type":"USER_INPUT","content":"prompt"}"#,
    );
    let chats = root.join(".gemini/tmp/p/chats");
    file(
        &chats,
        "session-chat.json",
        r#"{"sessionId":"gemini","messages":[{"type":"user","content":"prompt"}]}"#,
    );
    file(
        &chats,
        "session-chat.jsonl",
        r#"{"sessionId":"incomplete"}"#,
    );

    let result = archive(root);
    assert_eq!(result.sources.len(), 3);
    assert_eq!(kinds(&events(get(&result.sources, "agy"))), ["turn_start"]);
    assert_eq!(
        kinds(&events(get(&result.sources, "codex"))),
        ["run_started"]
    );
    assert_eq!(
        kinds(&events(get(&result.sources, "gemini"))),
        ["turn_start"]
    );
    assert_eq!(result.errors.len(), 1);
}
