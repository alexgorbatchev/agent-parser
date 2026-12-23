//! OpenCode 2 stores the ordered content in session_message.data. Do not
//! join session_part as well: it indexes the same inline parts.
use crate::{
    common::{opt, s},
    *,
};
use rusqlite::Connection;
use serde_json::Value;

pub(crate) enum Selection<'a> {
    Session(&'a str),
    Message(&'a str),
}

pub(crate) fn rows(
    db: &Connection,
    selection: Selection<'_>,
) -> Result<(Vec<OpencodeMessage>, Vec<OpencodePart>), Error> {
    let (column, id) = match selection {
        Selection::Session(id) => ("session_id", id),
        Selection::Message(id) => ("id", id),
    };
    let columns = crate::sqlite::projection(
        db,
        "session_message",
        "id,session_id,type,time_created,data,time_updated",
        &["id", "session_id", "type", "time_created", "data"],
    )?;
    let mut stmt = db.prepare(&format!(
        "SELECT {columns} FROM session_message
         WHERE {column}=? ORDER BY seq,id"
    ))?;
    let mut rows = stmt.query([id])?;
    let mut messages = vec![];
    let mut parts = vec![];
    while let Some(row) = rows.next()? {
        let role: String = row.get(2)?;
        let raw: String = row.get(4)?;
        let value: Value = serde_json::from_str(&raw)?;
        let model = &value["model"];
        let data = OpencodeMessageData {
            role,
            summary: value.get("summary").cloned(),
            model_id: s(model, "id").into(),
            provider_id: s(model, "providerID").into(),
            time: serde_json::from_value(value["time"].clone())?,
            tokens: serde_json::from_value(value["tokens"].clone())?,
            cost: value["cost"].as_f64(),
            finish: opt(s(&value, "finish")),
            error: value.get("error").cloned(),
            ..Default::default()
        };
        let msg = OpencodeMessage {
            id: row.get(0)?,
            session_id: row.get(1)?,
            time_created: value["time"]["created"].as_i64().unwrap_or(row.get(3)?),
            time_updated: row.get(5)?,
            data,
        };
        let mut append = |ordinal: usize, data: OpencodePartData| {
            parts.push(OpencodePart {
                id: format!("{}:{ordinal}", msg.id),
                message_id: msg.id.clone(),
                session_id: msg.session_id.clone(),
                time_created: msg.time_created,
                time_updated: msg.time_updated,
                data,
            });
        };
        match msg.data.role.as_str() {
            "user" => append(
                0,
                OpencodePartData {
                    part_type: "text".into(),
                    text: s(&value, "text").into(),
                    images: images(&value["files"]),
                    ..Default::default()
                },
            ),
            "assistant" => {
                for (ordinal, item) in history::items(&value["content"]).iter().enumerate() {
                    if let Some(data) = part(item) {
                        append(ordinal, data)
                    }
                }
            }
            _ => {}
        }
        messages.push(msg);
    }
    Ok((messages, parts))
}

fn images(content: &Value) -> Vec<Image> {
    history::items(content)
        .iter()
        .filter(|v| s(v, "mime").starts_with("image/") && !s(v, "uri").is_empty())
        .map(|v| Image {
            media_type: s(v, "mime").into(),
            url: s(v, "uri").into(),
            ..Default::default()
        })
        .collect()
}

fn part(item: &Value) -> Option<OpencodePartData> {
    let mut part = OpencodePartData {
        part_type: s(item, "type").into(),
        ..Default::default()
    };
    match part.part_type.as_str() {
        "text" | "reasoning" => part.text = s(item, "text").into(),
        "tool" => {
            part.call_id = s(item, "id").into();
            part.tool = s(item, "name").into();
            let state = &item["state"];
            let error = &state["error"];
            part.images = images(&state["content"]);
            part.state = Some(OpencodeToolPartState {
                status: s(state, "status").into(),
                title: s(state, "title").into(),
                input: state["input"].as_object().cloned(),
                output: history::text(&state["content"]),
                error: error.as_str().unwrap_or_else(|| s(error, "message")).into(),
                ..Default::default()
            });
        }
        _ => return None,
    }
    Some(part)
}
