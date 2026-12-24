use crate::{
    common::{record, s},
    discovery::bounded_line,
    record::attach,
    *,
};
use std::{collections::HashMap, path::Path};

/// Read a discovered session. Return false from the callback to stop. Errors
/// after a delivered prefix are returned to the caller, without retracting it.
pub fn visit_session_events<R: SessionReader>(
    source: &SessionSource<R>,
    mut visit: impl FnMut(ParsedEvent) -> bool,
) -> Result<(), Error> {
    source
        .harness
        .visit(source, &mut |event| visit(locate(source, event)))
}

/// As [visit_session_events], but a transcript line that cannot be read is reported and skipped
/// instead of ending the session. An error that prevents reading on is still returned.
pub fn visit_stored_session(
    source: &SessionSource,
    mut visit: impl FnMut(ParsedEvent) -> bool,
    mut report: impl FnMut(Error),
) -> Result<(), Error> {
    visit_builtin(
        source,
        &mut |event| visit(locate(source, event)),
        &mut |error| {
            report(error);
            Ok(())
        },
    )
}

fn locate<R>(source: &SessionSource<R>, mut event: ParsedEvent) -> ParsedEvent {
    if event.cwd.is_empty() {
        event.cwd = source.cwd.to_string_lossy().into_owned();
    }
    if event.git_branch.is_empty() {
        event.git_branch.clone_from(&source.git_branch);
    }
    event
}

pub(crate) fn visit_builtin(
    source: &SessionSource,
    mut emit: &mut dyn FnMut(ParsedEvent) -> bool,
    report: &mut dyn FnMut(Error) -> Result<(), Error>,
) -> Result<(), Error> {
    let path = &source.path;
    let cwd = source.cwd.to_string_lossy();
    match source.harness {
        Harness::T3Code => return t3::visit(source, emit),
        Harness::Gemini => return gemini::visit(source, &mut emit),
        Harness::Grokbot => return grokbot::visit(path, &source.session_id, &mut emit),
        Harness::Opencode => {
            for event in OpencodeDb::open(path)?.reconstruct_session_events(&source.session_id)? {
                if !emit(event) {
                    break;
                }
            }
            return Ok(());
        }
        Harness::Copilot if path.ends_with("workspace.yaml") => return Ok(()),
        _ => {}
    }
    let mut reader = open_transcript(path)?;
    let mut claude = ClaudeCodeParser::new();
    let mut codex = CodexParser::new();
    let mut agy = AgyParser::new();
    let mut times = if source.harness == Harness::Grok {
        PromptTimes::read(path)?
    } else {
        PromptTimes::default()
    };
    let mut inherited = source.is_fork;
    let mut line = vec![];
    let mut offset = 0;
    while bounded_line(&mut reader, &mut line)? {
        // An unfinished last line keeps its identity once its line ending is written.
        offset += line.len() as u64 + u64::from(!line.ends_with(b"\n"));
        while matches!(line.last(), Some(b'\n' | b'\r')) {
            line.pop();
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        if inherited {
            let v = match record(&line) {
                Ok(v) => v,
                Err(error) => {
                    report(error)?;
                    continue;
                }
            };
            match source.harness {
                Harness::Muse if s(&v, "type") != "session_header" => {
                    if s(&v, "source") != "runtime.side_chat" {
                        continue;
                    }
                    inherited = false;
                }
                Harness::ClaudeCode if s(&v, "type") == "fork-context-ref" => inherited = false,
                Harness::ClaudeCode | Harness::Pi if s(&v, "type") != "session" => {
                    if let Some(boundary) = source.forked_at
                        && let Some(at) = v["timestamp"]
                            .as_i64()
                            .or_else(|| activity::activity_time(&v["timestamp"]).ok().flatten())
                    {
                        if at <= boundary {
                            continue;
                        }
                        inherited = false;
                    }
                }
                _ => {}
            }
        }
        let parsed = match source.harness {
            Harness::Agy => agy.parse_line(&line),
            Harness::ClaudeCode => claude.parse_line(&line),
            Harness::Codex => codex.parse_line(&line),
            Harness::Pi => parse_pi_line(&line, &cwd),
            Harness::Cursor => parse_cursor_line(&line),
            Harness::Copilot => parse_copilot_line(&line),
            Harness::Dsh => parse_dsh_line(&line),
            Harness::Muse => parse_muse_line(&line),
            Harness::Grok => times.parse(&line),
            Harness::Gemini | Harness::Grokbot | Harness::Opencode | Harness::T3Code => {
                unreachable!()
            }
        };
        let events = match parsed {
            Ok(events) if events.is_empty() => continue,
            Ok(events) => events,
            Err(error) => {
                report(error)?;
                continue;
            }
        };
        let record = RecordId {
            id: transcript_record_id(source.harness, &line, offset),
            ..Default::default()
        };
        if !events.into_iter().all(|event| emit(attach(event, &record))) {
            return Ok(());
        }
    }
    for event in codex.release_turn_start() {
        if !emit(event) {
            break;
        }
    }
    Ok(())
}

#[derive(Default)]
struct PromptTimes {
    by_index: HashMap<u64, i64>,
    ordered: std::collections::VecDeque<Option<i64>>,
}
impl PromptTimes {
    fn read(path: &Path) -> Result<Self, Error> {
        let updates = path.with_file_name("updates.jsonl");
        let mut times = Self::default();
        if !updates.is_file() {
            return Ok(times);
        }
        let mut reader = open_transcript(&updates)?;
        let mut prev = None;
        let mut line = vec![];
        while bounded_line(&mut reader, &mut line)? {
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let v = record(&line)?;
            let update = &v["params"]["update"];
            if s(update, "sessionUpdate") != "user_message_chunk" {
                prev = None;
                continue;
            }
            let index = update["_meta"]["promptIndex"].as_u64();
            if prev == Some(index) {
                continue;
            }
            prev = Some(index);
            let time = match v["timestamp"].as_f64() {
                Some(n) if n > 0.0 && n < 1e11 => Some((n * 1000.0) as i64),
                Some(n) => Some(n as i64),
                None => activity::activity_time(&v["timestamp"])?,
            };
            if let (Some(i), Some(t)) = (index, time) {
                times.by_index.entry(i).or_insert(t);
            }
            times.ordered.push_back(time);
        }
        // Unnumbered chunks can only be paired if neither stream has gaps.
        if times.by_index.is_empty() && !times.ordered.is_empty() {
            let mut count = 0;
            let mut history = open_transcript(path)?;
            while bounded_line(&mut history, &mut line)? {
                if line.iter().all(u8::is_ascii_whitespace) {
                    continue;
                }
                let v = record(&line)?;
                if s(&v, "type") == "user"
                    && history::grok(&v)?
                        .iter()
                        .any(|e| e.event_type == "turn_start")
                {
                    count += 1;
                }
            }
            if count != times.ordered.len() {
                times.ordered.clear();
            }
        }
        Ok(times)
    }
    fn parse(&mut self, line: &[u8]) -> Result<Vec<ParsedEvent>, Error> {
        let v = record(line)?;
        let mut events = history::grok(&v)?;
        if let Some(prompt) = events.iter_mut().find(|e| e.event_type == "turn_start") {
            let time = if let Some(index) = v["prompt_index"].as_u64() {
                self.by_index.get(&index).copied()
            } else if self.by_index.is_empty() {
                self.ordered.pop_front().flatten()
            } else {
                None
            };
            if v["timestamp"].is_null()
                && let Some(time) = time
            {
                prompt.timestamp = time
            }
        }
        Ok(events)
    }
}
