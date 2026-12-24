use crate::{
    Error, EventData, Image, ParsedEvent, RecordId, SessionSource, TokenUsage,
    common::*,
    discovery::bounded_line,
    history::{Events, items},
    record::{attach, editable},
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{BufReader, Seek, SeekFrom},
    path::Path,
};

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct Metadata {
    session_id: String,
    project_hash: Option<String>,
    #[serde(rename = "$set")]
    update: Option<SessionId>,
    #[serde(rename = "$rewindTo")]
    rewind: Option<String>,
    id: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct SessionId {
    session_id: String,
}

/// Read only identity fields during discovery. A project log can span many sessions.
pub(crate) fn ids(path: &Path, canceled: &dyn Fn() -> bool) -> Result<HashSet<String>, Error> {
    let mut reader = BufReader::new(File::open(path)?);
    let mut ids = HashSet::new();
    if path.extension().is_some_and(|e| e == "jsonl") {
        let mut line = vec![];
        let mut id = String::new();
        let mut has_header = false;
        while !canceled() && bounded_line(&mut reader, &mut line)? {
            if !line.windows(11).any(|w| w == br#""sessionId""#) {
                continue;
            }
            let meta: Metadata = serde_json::from_slice(&line)?;
            if meta.id.is_some() || meta.rewind.is_some() {
                continue;
            }
            if let Some(update) = meta.update {
                if !update.session_id.is_empty() {
                    id = update.session_id;
                }
            } else if meta.project_hash.is_some() && !meta.session_id.is_empty() {
                has_header = true;
                id = meta.session_id;
            } else if id.is_empty() {
                id = meta.session_id;
            }
        }
        // A partial upgrade must not supersede a readable legacy chat.
        if !has_header && !canceled() && path.with_extension("json").is_file() {
            return Err(Error::Invalid("incomplete Gemini session header".into()));
        }
        ids.insert(id);
    } else if path.ends_with("logs.json") {
        ids.extend(
            serde_json::from_reader::<_, Vec<SessionId>>(reader)?
                .into_iter()
                .map(|m| m.session_id),
        );
    } else {
        ids.insert(serde_json::from_reader::<_, SessionId>(reader)?.session_id);
    }
    ids.remove("");
    if ids.is_empty() && !canceled() && !path.ends_with("logs.json") {
        return Err(Error::Invalid("Gemini session ID missing".into()));
    }
    Ok(ids)
}

// Keep positions instead of retaining every response and inline attachment.
// Replacements keep their original position. A rewind removes its target too.
#[derive(Default)]
struct Replay {
    index: HashMap<String, usize>,
    messages: Vec<Position>,
}
struct Position {
    offset: u64,
    checkpoint_index: Option<usize>,
}
impl Replay {
    fn upsert(&mut self, v: &Value, position: Position) {
        let Some(id) = v["id"].as_str() else { return };
        if let Some(&at) = self.index.get(id) {
            self.messages[at] = position;
        } else {
            self.index.insert(id.to_owned(), self.messages.len());
            self.messages.push(position);
        }
    }

    fn apply(&mut self, v: &Value, offset: u64) {
        if let Some(target) = v["$rewindTo"].as_str() {
            let cut = self.index.get(target).copied().unwrap_or(0);
            self.messages.truncate(cut);
            self.index.retain(|_, at| *at < cut);
        } else if v["id"].is_string() {
            self.upsert(
                v,
                Position {
                    offset,
                    checkpoint_index: None,
                },
            );
        } else if let Some(messages) = checkpoint(v).as_array() {
            if v["$set"].is_object() {
                self.index.clear();
                self.messages.clear();
            }
            for (i, m) in messages.iter().enumerate() {
                self.upsert(
                    m,
                    Position {
                        offset,
                        checkpoint_index: Some(i),
                    },
                );
            }
        }
    }
}

fn checkpoint(v: &Value) -> &Value {
    &v.get("$set").unwrap_or(v)["messages"]
}

fn visit_log(
    mut reader: BufReader<File>,
    visit: &mut dyn FnMut(ParsedEvent) -> bool,
) -> Result<(), Error> {
    let mut replay = Replay::default();
    let mut line = vec![];
    let mut offset = 0;
    while bounded_line(&mut reader, &mut line)? {
        if !line.iter().all(u8::is_ascii_whitespace) {
            replay.apply(&record(&line)?, offset);
        }
        offset += line.len() as u64;
    }
    drop(replay.index);
    let mut current = None;
    let mut value = Value::Null;
    for (index, position) in replay.messages.into_iter().enumerate() {
        if current != Some(position.offset) {
            if offset != position.offset {
                reader.seek(SeekFrom::Start(position.offset))?;
            }
            bounded_line(&mut reader, &mut line)?;
            value = record(&line)?;
            current = Some(position.offset);
            offset = position.offset + line.len() as u64;
        }
        let msg = match position.checkpoint_index {
            Some(i) => &checkpoint(&value)[i],
            None => &value,
        };
        let record = message_record(msg, index);
        if !message(msg)?
            .into_iter()
            .all(|event| visit(attach(event, &record)))
        {
            break;
        }
    }
    Ok(())
}

/// Gemini rewrites its file when a message changes. Messages without an ID use their position.
fn message_record(message: &Value, index: usize) -> RecordId {
    let id = match message["id"].as_str().filter(|id| !id.is_empty()) {
        Some(id) => format!("message:{id}"),
        None => format!("at:{index}"),
    };
    editable(id, message, None)
}

pub(crate) fn visit(
    source: &SessionSource,
    visit: &mut dyn FnMut(ParsedEvent) -> bool,
) -> Result<(), Error> {
    let reader = BufReader::new(File::open(&source.path)?);
    if source.path.extension().is_some_and(|e| e == "jsonl") {
        return visit_log(reader, visit);
    }
    let log = source.path.ends_with("logs.json");
    let root: Value = serde_json::from_reader(reader)?;
    let messages = if log { &root } else { &root["messages"] };
    let Some(messages) = messages.as_array() else {
        return Err(Error::Invalid("missing Gemini messages array".into()));
    };
    for (index, msg) in messages.iter().enumerate() {
        if log && s(msg, "sessionId") != source.session_id {
            continue;
        }
        let record = message_record(msg, index);
        if !message(msg)?
            .into_iter()
            .all(|event| visit(attach(event, &record)))
        {
            break;
        }
    }
    Ok(())
}

fn message(v: &Value) -> Result<Vec<ParsedEvent>, Error> {
    let role = match s(v, "type") {
        "user" => "user",
        "gemini" => "assistant",
        _ => return Ok(vec![]),
    };
    let mut out = Events::new(&v["timestamp"], s(v, "model"))?;
    out.id = opt(s(v, "id"));
    let body = v.get("content").unwrap_or(&v["message"]);
    let mut images = vec![];
    let mut texts = vec![];
    let mut seen = HashSet::new();
    let parts = body
        .as_array()
        .map_or_else(|| std::slice::from_ref(body), Vec::as_slice);
    for part in parts {
        let raw = part.as_str().unwrap_or_else(|| s(part, "text"));
        if part["thought"] == true {
            out.message("thinking", raw, vec![])
        } else if !raw.is_empty() && !(role == "user" && raw.trim_start().starts_with('<')) {
            texts.push(raw)
        }
        let media = &part["inlineData"];
        if s(media, "mimeType").starts_with("image/") {
            images.push(Image {
                media_type: s(media, "mimeType").into(),
                data: s(media, "data").into(),
                ..Default::default()
            });
        }
        let call = &part["functionCall"];
        if call.is_object() {
            let id = s(call, "id");
            out.call(id, s(call, "name"), &call["args"]);
            if !id.is_empty() {
                seen.insert(id);
            }
        }
        let reply = &part["functionResponse"];
        if reply.is_object() {
            out.result(s(reply, "id"), s(reply, "name"), &reply["response"], None);
        }
    }
    out.message(role, &texts.join(""), images);
    for call in items(&v["toolCalls"]) {
        let (id, name) = (s(call, "id"), s(call, "name"));
        if !seen.contains(id) {
            out.call(id, name, &call["args"])
        }
        if let Some(result) = call.get("result").filter(|r| !r.is_null()) {
            out.result(
                id,
                name,
                result,
                call["status"].as_str().map(|status| status == "error"),
            );
        }
    }
    if let Some(tokens) = v.get("tokens").filter(|t| t.is_object()) {
        out.emit(
            "usage",
            EventData {
                usage: Some(TokenUsage {
                    input: n(tokens, "input"),
                    output: n(tokens, "output"),
                    reasoning: n(tokens, "thoughts"),
                    cache_read: n(tokens, "cached"),
                    total: n(tokens, "total"),
                    ..Default::default()
                }),
                native: Some(tokens.clone()),
                ..Default::default()
            },
        );
    }
    Ok(out.events)
}
