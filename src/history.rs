//! Shared event construction for persisted chat records.
use crate::{Error, EventData, Image, ParsedEvent, common::*, normalize_file_modification};
use serde_json::Value;

pub(crate) fn items(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}

pub(crate) fn text(v: &Value) -> String {
    match v {
        Value::Array(a) => a
            .iter()
            .filter_map(|part| part.as_str().or_else(|| part["text"].as_str()))
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Object(_) => s(v, "text").to_owned(),
        _ => v.as_str().unwrap_or_default().to_owned(),
    }
}

pub(crate) fn tagged<'a>(raw: &'a str, open: &str, close: &str) -> &'a str {
    let raw = raw.trim();
    if let Some((_, rest)) = raw.split_once(open)
        && let Some((body, _)) = rest.rsplit_once(close)
    {
        return body.trim();
    }
    if raw.starts_with('<') { "" } else { raw }
}

#[derive(Default)]
pub(crate) struct Events {
    pub events: Vec<ParsedEvent>,
    pub time: i64,
    pub model: Option<String>,
    pub id: Option<String>,
}

impl Events {
    pub fn new(time: &Value, model: &str) -> Result<Self, Error> {
        let time = match time {
            Value::Null => 0,
            Value::String(t) => t
                .parse::<i64>()
                .ok()
                .and_then(|v| v.checked_mul(1000))
                .or_else(|| {
                    chrono::DateTime::parse_from_rfc3339(t)
                        .ok()
                        .map(|v| v.timestamp_millis())
                })
                .ok_or_else(|| Error::Invalid("invalid message timestamp".into()))?,
            _ => time
                .as_i64()
                .ok_or_else(|| Error::Invalid("expected milliseconds".into()))?,
        };
        Ok(Self {
            time,
            model: opt(model),
            ..Default::default()
        })
    }
    pub fn emit(&mut self, kind: &str, mut data: EventData) {
        data.model.clone_from(&self.model);
        data.message_uuid.clone_from(&self.id);
        self.events.push(event(kind, self.time, "", "", data));
    }
    pub fn message(&mut self, role: &str, body: &str, images: Vec<Image>) {
        if body.trim().is_empty() && images.is_empty() {
            return;
        }
        let kind = match role {
            "user" => "turn_start",
            "assistant" => "agent_message",
            "thinking" => "thinking",
            _ => return,
        };
        self.emit(
            kind,
            EventData {
                role: Some(
                    if role == "thinking" {
                        "assistant"
                    } else {
                        role
                    }
                    .into(),
                ),
                content: opt(body),
                last_prompt: if role == "user" { opt(body) } else { None },
                images,
                ..Default::default()
            },
        );
    }
    pub fn call(&mut self, id: &str, name: &str, args: &Value) {
        let input = args
            .as_object()
            .cloned()
            .or_else(|| serde_json::from_str(args.as_str()?).ok());
        let ask = matches!(
            name,
            "ask_user" | "ask_question" | "AskUserQuestion" | "ask_user_question" | "ask_questions"
        );
        self.emit(
            if ask { "question_prompt" } else { "tool_call" },
            EventData {
                role: Some("assistant".into()),
                tool_name: opt(name),
                tool_call_id: opt(id),
                file_modification: normalize_file_modification(name, input.as_ref()),
                native: (input.is_none() && !args.is_null()).then(|| args.clone()),
                question: if ask {
                    input
                        .as_ref()
                        .and_then(|map| opt(&question(&Value::Object(map.clone()), true)))
                } else {
                    None
                },
                tool_input: input,
                ..Default::default()
            },
        );
    }
    pub fn result(&mut self, id: &str, name: &str, output: &Value, error: Option<bool>) {
        let body = match output {
            Value::Object(_) if output["content"].is_string() => s(output, "content").into(),
            Value::Array(parts) if parts.iter().all(|p| p["text"].is_string()) => text(output),
            _ => output
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| output.to_string()),
        };
        let mut images = crate::images::pi(output);
        images.extend(crate::images::claude(items(output)));
        self.emit(
            "tool_result",
            EventData {
                role: Some("toolResult".into()),
                tool_call_id: opt(id),
                tool_name: opt(name),
                tool_output: Some(body),
                native: (output.is_object() && output["content"].is_string())
                    .then(|| output.clone()),
                is_error: error,
                images,
                ..Default::default()
            },
        );
    }
}

pub(crate) fn parse(
    line: &[u8],
    decode: fn(&Value) -> Result<Vec<ParsedEvent>, Error>,
) -> Result<Vec<ParsedEvent>, Error> {
    if line.iter().all(u8::is_ascii_whitespace) {
        return Ok(vec![]);
    }
    let raw = record(line)?;
    for key in ["type", "role"] {
        if !raw[key].is_null() && !raw[key].is_string() {
            return Err(Error::Invalid(format!("{key} must be text")));
        }
    }
    decode(&raw)
}

/// Decode one Cursor agent transcript entry.
pub fn parse_cursor_line(line: &[u8]) -> Result<Vec<ParsedEvent>, Error> {
    parse(line, |v| {
        let message = &v["message"];
        let body = message.get("content").unwrap_or(message);
        let mut out = Events::new(&v["timestamp"], s(message, "model"))?;
        out.id = opt(s(message, "id"));
        chat(&mut out, s(v, "role"), body);
        Ok(out.events)
    })
}

fn chat(out: &mut Events, role: &str, body: &Value) {
    let mut texts = vec![];
    let push_text = |texts: &mut Vec<String>, raw: &str| {
        let clean = if role == "user" {
            tagged(raw, "<user_query>", "</user_query>")
        } else {
            raw
        };
        if !clean.is_empty() {
            texts.push(clean.into())
        }
    };
    if let Some(raw) = body.as_str() {
        push_text(&mut texts, raw)
    }
    let mut images = vec![];
    for part in items(body) {
        let kind = s(part, "type");
        if matches!(kind, "tool_use" | "tool_result" | "thinking") {
            out.message(role, &texts.join("\n"), std::mem::take(&mut images));
            texts.clear();
        }
        match kind {
            "image" => {
                let block = std::slice::from_ref(part);
                images.extend(crate::images::claude(block));
                if !s(part, "data").is_empty() {
                    images.push(Image {
                        media_type: s(part, "mimeType").into(),
                        data: s(part, "data").into(),
                        ..Default::default()
                    });
                }
            }
            "thinking" => out.message("thinking", s(part, "thinking"), vec![]),
            "tool_use" => out.call(s(part, "id"), s(part, "name"), &part["input"]),
            "tool_result" => out.result(
                s(part, "tool_use_id"),
                "",
                &part["content"],
                part["is_error"].as_bool(),
            ),
            "text" | "input_text" | "output_text" | "" => push_text(&mut texts, s(part, "text")),
            _ => {}
        }
    }
    out.message(role, &texts.join("\n"), images);
}

/// Decode one GitHub Copilot CLI event.
pub fn parse_copilot_line(line: &[u8]) -> Result<Vec<ParsedEvent>, Error> {
    parse(line, |v| {
        let data = &v["data"];
        let mut out = Events::new(&v["timestamp"], s(data, "model"))?;
        let id = s(data, "toolCallId");
        let name = s(data, "toolName");
        match s(v, "type") {
            "session.start" => out.events.push(event(
                "run_started",
                out.time,
                s(&data["context"], "cwd"),
                s(&data["context"], "branch"),
                EventData {
                    model: opt(s(data, "selectedModel")),
                    ..Default::default()
                },
            )),
            "user.message" | "assistant.message" => {
                out.id = opt(s(data, "messageId")).or_else(|| opt(s(v, "id")));
                let role = if s(v, "type") == "user.message" {
                    "user"
                } else {
                    "assistant"
                };
                if !data["content"].is_null() && !data["content"].is_string() {
                    return Err(Error::Invalid(
                        "Copilot message content must be text".into(),
                    ));
                }
                out.message(role, s(data, "content"), vec![]);
            }
            "tool.execution_start" => out.call(id, name, &data["arguments"]),
            "tool.execution_complete" => out.result(
                id,
                name,
                data.get("result").unwrap_or(&data["error"]),
                data["success"].as_bool().map(|ok| !ok),
            ),
            "session.error" => out.emit(
                "error",
                EventData {
                    is_error: Some(true),
                    content: opt(s(data, "message")),
                    ..Default::default()
                },
            ),
            _ => {}
        }
        Ok(out.events)
    })
}

/// Decode one Grok CLI history record. The session visitor also reads prompt times.
pub fn parse_grok_line(line: &[u8]) -> Result<Vec<ParsedEvent>, Error> {
    parse(line, grok)
}

pub(crate) fn grok(v: &Value) -> Result<Vec<ParsedEvent>, Error> {
    let mut out = Events::new(&v["timestamp"], s(v, "model_id"))?;
    match s(v, "type") {
        role @ ("user" | "assistant") => {
            chat(&mut out, role, &v["content"]);
            for call in items(&v["tool_calls"]) {
                let fun = call.get("function").unwrap_or(call);
                out.call(s(call, "id"), s(fun, "name"), &fun["arguments"]);
            }
        }
        "tool_result" => out.result(
            first(v, &["tool_call_id", "id"]),
            s(v, "name"),
            &v["content"],
            v["is_error"].as_bool(),
        ),
        "backend_tool_call" => out.call(s(v, "id"), s(v, "name"), &v["kind"]),
        _ => {}
    }
    Ok(out.events)
}

/// Decode one DeepSeek Harness record, using committed messages rather than attempts.
pub fn parse_dsh_line(line: &[u8]) -> Result<Vec<ParsedEvent>, Error> {
    parse(line, |v| {
        let data = &v["data"];
        let msg = &data["message"];
        let mut out = Events::new(
            v.get("time").unwrap_or(&v["createdAt"]),
            s(&msg["source"], "model"),
        )?;
        match s(v, "type") {
            "session" => out.events.push(event(
                "run_started",
                out.time,
                s(v, "cwd"),
                "",
                EventData::default(),
            )),
            "session/title" => out.emit(
                "title_change",
                EventData {
                    title: opt(s(data, "title")),
                    ..Default::default()
                },
            ),
            "user/message"
                if matches!(s(&data["source"], "kind"), "user" | "user-question-reply") =>
            {
                let body = &data["content"];
                out.message("user", &text(body), crate::images::pi(body));
                if let Some(prompt) = out.events.last_mut() {
                    prompt.data.tool_call_id = opt(s(&data["source"], "callId"));
                }
            }
            "assistant/message" => {
                for part in items(&msg["content"]) {
                    match s(part, "type") {
                        "text" => out.message("assistant", s(part, "text"), vec![]),
                        "tool-call" => out.call(s(part, "id"), s(part, "name"), &part["arguments"]),
                        "reasoning" => out.message("thinking", s(part, "text"), vec![]),
                        _ => {}
                    }
                }
            }
            "tool/result" => {
                let id = first(msg, &["toolCallId", "callId", "id"]);
                out.result(
                    if id.is_empty() { s(data, "callId") } else { id },
                    s(msg, "name"),
                    &msg["content"],
                    msg["isError"].as_bool(),
                );
            }
            _ => {}
        }
        Ok(out.events)
    })
}

/// Decode one Muse item. Use the session visitor to skip inherited side-chat records.
pub fn parse_muse_line(line: &[u8]) -> Result<Vec<ParsedEvent>, Error> {
    parse(line, |v| {
        let item = &v["item"];
        let mut out = Events::new(&v["created_at"], s(item, "model"))?;
        match s(v, "type") {
            "session_header" => out.emit("run_started", EventData::default()),
            "compaction_checkpoint" => out.emit(
                "compaction",
                EventData {
                    content: opt(s(v, "summary")),
                    ..Default::default()
                },
            ),
            "item" => match s(item, "type") {
                "message" | "message_parts" => {
                    let role = s(item, "role");
                    if role != "user" || s(v, "source") != "runtime.onboarding" {
                        let body = item.get("parts").unwrap_or(&item["text"]);
                        let images = items(body)
                            .iter()
                            .filter(|p| {
                                s(p, "type") == "file_ref"
                                    && matches!(
                                        s(p, "path")
                                            .rsplit_once('.')
                                            .map(|(_, ext)| ext.to_ascii_lowercase())
                                            .as_deref(),
                                        Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "avif")
                                    )
                            })
                            .map(|p| Image {
                                url: s(p, "path").into(),
                                ..Default::default()
                            })
                            .collect();
                        out.message(role, &text(body), images);
                    }
                }
                "commentary_text" => out.message("assistant", s(item, "text"), vec![]),
                "thinking" => out.message("thinking", s(item, "thinking"), vec![]),
                "function_call" => out.call(
                    first(item, &["call_id", "id"]),
                    s(item, "name"),
                    &item["arguments"],
                ),
                "function_call_output" => out.result(s(item, "call_id"), "", &item["output"], None),
                _ => {}
            },
            _ => {}
        }
        Ok(out.events)
    })
}
