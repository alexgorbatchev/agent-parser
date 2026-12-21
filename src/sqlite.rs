use rusqlite::Connection;
use std::collections::HashSet;

/// Project a fixed list of known columns, tolerating optional fields missing
/// from older databases. Only caller-supplied constants become SQL text.
pub(crate) fn projection(
    db: &Connection,
    table: &str,
    fields: &str,
    required: &[&str],
) -> rusqlite::Result<String> {
    let mut stmt = db.prepare("SELECT name FROM pragma_table_info(?)")?;
    let names = stmt
        .query_map([table], |row| row.get(0))?
        .collect::<rusqlite::Result<HashSet<String>>>()?;
    Ok(fields
        .split(',')
        .map(|field| {
            if names.contains(field) || required.contains(&field) {
                field
            } else if field.starts_with("tokens_") {
                "0"
            } else {
                "NULL"
            }
        })
        .collect::<Vec<_>>()
        .join(","))
}
