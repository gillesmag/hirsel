use super::session::EntryRequest;
use super::*;

pub(super) fn lines(args: &Schema, text: &str) -> Result<Vec<Vec<u8>>, Error> {
    let lines: Vec<Vec<u8>> = text
        .lines()
        .enumerate()
        .map(|(i, line)| {
            let line_error = |e: &dyn std::fmt::Display| format!("line {}: {e}", i + 1);
            let object: Map<String, Value> =
                serde_json::from_str(line).map_err(|e| line_error(&e))?;
            let mut flags = Vec::new();
            for (name, value) in object {
                flags.push(format!("--{name}"));
                flags.push(match value {
                    Value::String(text) => text,
                    value => value.to_string(),
                });
            }
            arguments(args, &flags).map_err(|e| line_error(&e).into())
        })
        .collect::<Result<_, Error>>()?;
    if lines.is_empty() {
        return Err("the --each file has no lines".into());
    }
    Ok(lines)
}

enum Fate {
    Applied,
    Spent,
    Mismatch,
    Unsettled,
}

fn fate(outcome: &Value) -> Fate {
    match outcome["tag"].as_str() {
        Some("Returned") if outcome["value"]["tag"] == "Ok" => Fate::Applied,
        Some("Returned" | "Failed") => Fate::Spent,
        Some("Refused") if outcome["value"]["tag"] == "RequestMismatch" => Fate::Mismatch,
        _ => Fate::Unsettled,
    }
}

fn changed(line: usize) -> Error {
    format!("line {line} changed after it ran on this stream; use a new --stream").into()
}

pub(super) fn run(
    request: EntryRequest<'_>,
    result: &Schema,
    stream: (u64, u64),
    lines: &[Vec<u8>],
    mut out: impl Write,
) -> Result<i32, Error> {
    if request.local() {
        return Err("--each requires a recovered transaction".into());
    }
    let mut session = request.open(None)?;
    let resent = match session.latest(stream)? {
        None => None,
        Some((q, _)) => Some(
            usize::try_from(q)
                .ok()
                .filter(|&at| at < lines.len())
                .ok_or_else(|| {
                    format!(
                        "the stream's latest position is {q}, past this file's {} lines; use a new --stream",
                        lines.len()
                    )
                })?,
        ),
    };
    let start = resent.unwrap_or(0);
    session.name_stream(stream, start as u64);
    for (i, line) in lines.iter().enumerate().skip(start) {
        session.wait_again();
        let outcome = decode_outcome(result, session.call(&(i as u64).to_le_bytes(), line)?)?;
        let fate = fate(&outcome);
        match fate {
            Fate::Mismatch => return Err(changed(i + 1)),
            Fate::Applied | Fate::Spent if resent == Some(i) => {
                writeln!(out, "line {}: already ran: {outcome}", i + 1)?;
                continue;
            }
            _ => writeln!(out, "line {}: {outcome}", i + 1)?,
        }
        match fate {
            Fate::Applied => {}
            Fate::Spent => {
                eprintln!(
                    "stopped at line {}: positions 0..{i} are spent; rerunning this file resumes at line {}; to retry line {}, run it on a new stream",
                    i + 1,
                    i + 2,
                    i + 1
                );
                return Ok(1);
            }
            _ => {
                eprintln!(
                    "stopped at line {}; rerunning this file resumes from the stream's latest position",
                    i + 1
                );
                return Ok(1);
            }
        }
    }
    Ok(0)
}
