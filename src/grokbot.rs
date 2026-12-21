use crate::{Error, ParsedEvent, history::Events};
use rusqlite::{Connection, OpenFlags};
use std::path::Path;

const VALID: &str = "typeof(agent_id)='text' AND typeof(role)='text' AND typeof(body)='text' AND typeof(timestamp_ms)='integer'";

fn open(path: &Path) -> Result<Connection, Error> {
    Ok(Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?)
}

pub(crate) fn sessions(
    path: &Path,
    canceled: &dyn Fn() -> bool,
) -> Result<Vec<(String, i64)>, Error> {
    let db = open(path)?;
    let mut stmt = db.prepare(&format!(
        "SELECT agent_id,max(timestamp_ms) FROM messages WHERE {VALID} GROUP BY agent_id"
    ))?;
    let mut result = vec![];
    let mut rows = stmt.query([])?;
    while !canceled()
        && let Some(row) = rows.next()?
    {
        let id: String = row.get(0)?;
        if !matches!(id.as_str(), "" | "." | "..") && !id.contains(['/', '\\']) {
            result.push((id, row.get(1)?));
        }
    }
    Ok(result)
}

pub(crate) fn visit(
    path: &Path,
    id: &str,
    visit: &mut dyn FnMut(ParsedEvent) -> bool,
) -> Result<(), Error> {
    let db = open(path)?;
    let mut stmt = db.prepare(&format!(
        "SELECT role,body,timestamp_ms FROM messages WHERE agent_id=? AND {VALID}
         ORDER BY seq IS NULL,seq,timestamp_ms,id"
    ))?;
    let mut rows = stmt.query([id])?;
    while let Some(row) = rows.next()? {
        let mut out = Events {
            time: row.get(2)?,
            ..Default::default()
        };
        let role: String = row.get(0)?;
        if matches!(role.as_str(), "user" | "assistant") {
            out.message(&role, &row.get::<_, String>(1)?, vec![]);
            if !out.events.into_iter().all(&mut *visit) {
                break;
            }
        }
    }
    Ok(())
}
