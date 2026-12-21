//! Decode the persisted turn item, never UI summaries or the event journal.
use crate::{
    Error, EventData, FileModification, Image, ParsedEvent,
    common::{first, opt, s},
    history::{Events, items},
};
use serde_json::{Value, json};

pub(super) fn message(
    id: &str,
    role: &str,
    body: &str,
    time: i64,
    attachments: &Value,
) -> Vec<ParsedEvent> {
    let mut out = Events {
        time,
        id: opt(id),
        ..Default::default()
    };
    write_message(&mut out, role, body, attachments);
    out.events
}

fn write_message(out: &mut Events, role: &str, body: &str, attachments: &Value) {
    let images = items(attachments)
        .iter()
        .filter(|a| a["type"] == "image")
        .map(|a| Image {
            file_id: s(a, "id").into(),
            media_type: s(a, "mimeType").into(),
            ..Default::default()
        })
        .collect();
    out.message(role, body, images);
    if !items(attachments).is_empty() {
        // Keep attachment-only prompts even for files without an image preview.
        if out.events.is_empty() && matches!(role, "user" | "assistant") {
            out.emit(
                if role == "user" {
                    "turn_start"
                } else {
                    "agent_message"
                },
                EventData {
                    role: opt(role),
                    ..Default::default()
                },
            );
        }
        if let Some(event) = out.events.last_mut() {
            event.data.native = Some(json!({"attachments":attachments}));
        }
    }
}

pub(super) fn decode(v: &Value, model: Option<String>) -> Result<Vec<ParsedEvent>, Error> {
    let start = v
        .get("startedAt")
        .filter(|t| !t.is_null())
        .unwrap_or(&v["updatedAt"]);
    let mut out = Events::new(start, model.as_deref().unwrap_or_default())?;
    out.id = opt(first(v, &["messageId", "id"]));
    let kind = s(v, "type");
    match kind {
        "user_message" | "assistant_message" => {
            let role = if kind == "user_message" {
                "user"
            } else {
                "assistant"
            };
            write_message(&mut out, role, s(v, "text"), &v["attachments"]);
            if let Some(e) = out.events.last_mut() {
                if matches!(s(v, "inputIntent"), "steer" | "promoted_queued_to_steer") {
                    e.event_type = "message_absorbed".into();
                    e.data.last_prompt = None;
                }
                for key in [
                    "inputIntent",
                    "senderThreadId",
                    "linkedSender",
                    "scheduledTaskId",
                    "phase",
                    "streaming",
                ] {
                    if let Some(value) = v.get(key) {
                        e.data.native.get_or_insert_with(|| json!({}))[key] = value.clone();
                    }
                }
            }
        }
        "reasoning" => out.message("thinking", s(v, "text"), vec![]),
        "proposed_plan" => out.message("assistant", s(v, "markdown"), vec![]),
        "compaction" | "error" | "system_notice" => {
            let body = match kind {
                "error" => s(&v["failure"], "message"),
                "compaction" => s(v, "summary"),
                _ => s(v, "message"),
            };
            out.emit(
                kind,
                EventData {
                    content: opt(body),
                    ..Default::default()
                },
            );
        }
        _ => tool(&mut out, v, kind)?,
    }
    Ok(out.events)
}

fn tool(out: &mut Events, v: &Value, kind: &str) -> Result<(), Error> {
    let id = [
        s(v, "requestId"),
        s(&v["nativeItemRef"], "nativeId"),
        s(v, "id"),
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .unwrap_or_default();
    let (name, args, result) = match kind {
        "command_execution" => (
            "command_execution",
            json!({"command":v["input"]}),
            &v["output"],
        ),
        "dynamic_tool" => (s(v, "toolName"), v["input"].clone(), &v["output"]),
        "user_input_request" => (
            "ask_user_question",
            json!({"questions":v["questions"]}),
            &v["questionAnswer"],
        ),
        "approval_request" => (
            "approval_request",
            json!({"prompt":v["prompt"],"reason":v["reason"],"options":v["options"]}),
            &Value::Null,
        ),
        "file_search" => (
            "file_search",
            json!({"pattern":v["pattern"]}),
            &v["results"],
        ),
        "web_search" => (
            "web_search",
            json!({"patterns":v["patterns"]}),
            &v["results"],
        ),
        "subagent" => (
            "subagent",
            json!({"prompt":v["prompt"],"childThreadId":v["childThreadId"],"subagentId":v["subagentId"]}),
            &v["result"],
        ),
        "file_change" => (
            "file_change",
            json!({"file_path":v["fileName"],"operation":v["operation"],"diff":v["diffStr"],"old_str":v["oldStr"],"new_str":v["newStr"],"changes":v["changes"]}),
            &Value::Null,
        ),
        _ => return Ok(()),
    };
    out.call(id, name, &args);
    if kind == "file_change"
        && let Some(event) = out.events.last_mut()
    {
        file_change(&mut event.data, v);
    }
    let exit = v["exitCode"].as_i64();
    if !result.is_null() || exit.is_some() {
        if !v["completedAt"].is_null() {
            out.time = super::time(s(v, "completedAt"))?;
        }
        let error = if v["status"] == "failed" || v["outputIndicatesFailure"] == true {
            Some(true)
        } else if v["status"] == "completed" {
            Some(false)
        } else {
            None
        };
        out.result(id, name, result, error);
        if let Some(event) = out.events.last_mut() {
            event.data.exit_code = exit;
            if result.is_null() {
                event.data.tool_output = None;
            }
        }
    }
    Ok(())
}

// A T3 item can describe several files. Keep the original list in tool_input,
// and attach a normalized change only when it belongs to one identifiable path.
fn file_change(data: &mut EventData, v: &Value) {
    let (operation, path, previous) = match items(&v["changes"]) {
        [] => (s(v, "operation"), s(v, "fileName"), ""),
        [one] => (s(one, "operation"), s(one, "path"), s(one, "oldPath")),
        _ => {
            data.file_modification = None;
            return;
        }
    };
    if path.is_empty() {
        return;
    }
    let action = match operation {
        "create" => "WRITE",
        "delete" => "DELETE",
        "move" | "edit" => "EDIT",
        _ => return,
    };
    let change = data
        .file_modification
        .get_or_insert_with(FileModification::default);
    change.file_path = path.into();
    change.action = action.into();
    if !previous.is_empty() {
        change.previous_path = previous.into();
    }
    if operation == "create" {
        change.content = v["newStr"].as_str().map(str::to_owned);
    }
}
