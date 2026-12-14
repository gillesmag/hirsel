use super::session::{EntryRequest, HANDLE, Session, Unit, locally_unknown};
use super::*;
use hirsel_client::protocol::{Group, Row};
use std::collections::VecDeque;

pub(super) struct Query<'a> {
    session: Session<'a>,
    entry: &'a Entry,
    lines: VecDeque<Value>,
    complete: bool,
    ended: bool,
}

pub(super) fn run(
    request: EntryRequest<'_>,
    argument: &[u8],
    follow: bool,
    mut output: impl Write,
) -> Result<i32, Error> {
    let mut query = Query::start(request, argument)?;
    loop {
        let line = query.next()?;
        writeln!(output, "{line}")?;
        output.flush()?;
        if query.ended {
            return Ok(1);
        }
        if query.complete && !follow {
            return Ok(0);
        }
    }
}

impl<'a> Query<'a> {
    pub fn start(request: EntryRequest<'a>, argument: &[u8]) -> Result<Self, Error> {
        let entry = request.entry;
        let mut session = request.open(None)?;
        session.subscribe(argument)?;
        Ok(Self {
            session,
            entry,
            lines: VecDeque::new(),
            complete: false,
            ended: false,
        })
    }

    pub fn next(&mut self) -> Result<Value, Error> {
        loop {
            if let Some(line) = self.lines.pop_front() {
                return Ok(line);
            }
            match self.session.next()? {
                Unit::Batch(batch) => {
                    let Some(version) = batch.version else {
                        continue;
                    };
                    for group in &batch.groups {
                        let line = match group {
                            Group::Complete(HANDLE, value, rows, _) => {
                                self.cut(version, Some(value), rows, true)?
                            }
                            Group::Delta(HANDLE, value, rows, events, _) => {
                                if !self.complete {
                                    return Err(
                                        "query received a delta before its complete image".into()
                                    );
                                }
                                if !events.is_empty() {
                                    return Err("query group carries events".into());
                                }
                                self.cut(version, value.as_ref(), rows, false)?
                            }
                            _ => return Err("Batch names an unexpected subscription".into()),
                        };
                        self.complete = true;
                        self.session.follow();
                        self.lines.push_back(line);
                    }
                }
                Unit::Reset(version, _) => {
                    self.complete = false;
                    self.session.wait_again();
                    return Ok(json!({"tag": "Reset", "version": version}));
                }
                Unit::Latest(_) => {}
                Unit::Over(over) => {
                    if over.refused {
                        return Err(over.reason.into());
                    }
                    self.ended = true;
                    return match &over.outcome {
                        Some(outcome) => self.session.outcome(outcome),
                        None => Ok(locally_unknown(over.reason)),
                    };
                }
            }
        }
    }

    fn cut(
        &self,
        version: u64,
        value: Option<&Vec<u8>>,
        rows: &[Row],
        complete: bool,
    ) -> Result<Value, Error> {
        let rows = rows
            .iter()
            .map(|row| {
                let slot = self
                    .entry
                    .slots
                    .get(usize::from(row.slot))
                    .ok_or("unknown row slot")?;
                let key = row
                    .key
                    .get(4..)
                    .ok_or("row key lacks its collection prefix")?;
                let value = match &row.value {
                    Some(value) => json!({"tag": "Some", "value": decode(&slot.value, value)?}),
                    None if !complete => json!({"tag": "None"}),
                    None => return Err("invalid row value in query group".into()),
                };
                Ok(json!({"slot": slot.name, "key": hex::encode(key), "value": value}))
            })
            .collect::<Result<Vec<_>, Error>>()?;
        let mut line =
            json!({"tag": "Cut", "version": version, "complete": complete, "rows": rows});
        // A Complete carries the value. A Delta carries it only when it changed.
        if let Some(value) = value {
            line["value"] = decode(&self.entry.result, value)?;
        }
        Ok(line)
    }
}

impl Query<'_> {
    pub fn ended(&self) -> bool {
        self.ended
    }
}
