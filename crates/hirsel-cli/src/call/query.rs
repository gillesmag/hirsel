use super::session::{EntryRequest, HANDLE, Session, Unit, locally_unknown};
use super::*;
use hirsel_client::protocol::{Group, Row};
use hirsel_sdk::Disclosure;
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
                                cut(self.entry, version, Some(value), rows, true)?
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
                                cut(self.entry, version, value.as_ref(), rows, false)?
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
}

impl Query<'_> {
    pub fn ended(&self) -> bool {
        self.ended
    }
}

fn cut(
    entry: &Entry,
    version: u64,
    value: Option<&Vec<u8>>,
    rows: &[Row],
    complete: bool,
) -> Result<Value, Error> {
    let rows = rows
        .iter()
        .map(|row| {
            let slot = entry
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
    let mut line = json!({
        "tag": "Cut",
        "version": version,
        "complete": complete,
        "basis": "live",
        "rows": rows,
    });
    if complete {
        line["slots"] = entry
            .slots
            .iter()
            .map(|slot| {
                json!({
                    "name": slot.name,
                    "kind": slot.kind,
                    "disclosed": slot.disclosure == Disclosure::Disclosed,
                })
            })
            .collect();
        line["retention"] = json!(entry.retention);
    }
    // A Complete carries the value. A Delta carries it only when it changed.
    if let Some(value) = value {
        line["value"] = decode(&entry.result, value)?;
    }
    Ok(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn board(slots: Value) -> Catalog {
        let u64_schema = || Schema::value(json!([6]), vec![]);
        let manifest = json!({
            "version": 2, "launch": {"digest": [], "target": "test", "n_place": "0"},
            "entries": [{
                "kind": "query", "module": ["m"], "name": "board",
                "identity": b"\x03app@1/m/board(take u64)->u64".to_vec(),
                "args": u64_schema(), "result": u64_schema(),
                "args_fp": "1", "result_fp": "2", "slots": slots,
                "retention": {"tag": "pinnable", "max_bytes": "1048576"},
            }],
        });
        Catalog::read(manifest.to_string().as_bytes()).unwrap()
    }

    fn slot(name: &str, kind: &str, disclosure: &str) -> Value {
        let u64_schema = Schema::value(json!([6]), vec![]);
        json!({"name": name, "kind": kind, "disclosure": disclosure,
               "key": u64_schema, "value": u64_schema})
    }

    #[test]
    fn query_cut_reports_declared_slots_and_live_basis_without_private_state() {
        let catalog = board(json!([
            slot("cards", "table", "disclosed"),
            slot("comments", "log", "opaque"),
        ]));
        let entry = &catalog.entries[0];
        let row = |slot, value: Option<u64>| Row {
            slot,
            key: [0, 0, 0, 0, 7].to_vec(),
            value: value.map(|value| value.to_le_bytes().to_vec()),
        };
        let complete = cut(
            entry,
            9,
            Some(&5u64.to_le_bytes().to_vec()),
            &[row(0, Some(3)), row(1, Some(4))],
            true,
        )
        .unwrap();
        assert_eq!(
            complete,
            json!({
                "tag": "Cut", "version": 9, "complete": true, "basis": "live",
                "rows": [
                    {"slot": "cards", "key": "07", "value": {"tag": "Some", "value": 3}},
                    {"slot": "comments", "key": "07", "value": {"tag": "Some", "value": 4}},
                ],
                "slots": [
                    {"name": "cards", "kind": "table", "disclosed": true},
                    {"name": "comments", "kind": "log", "disclosed": false},
                ],
                "retention": {"tag": "pinnable", "max_bytes": "1048576"},
                "value": 5,
            }),
        );
        let delta = cut(entry, 10, None, &[row(0, None)], false).unwrap();
        assert_eq!(
            delta,
            json!({
                "tag": "Cut", "version": 10, "complete": false, "basis": "live",
                "rows": [{"slot": "cards", "key": "07", "value": {"tag": "None"}}],
            }),
        );
    }

    #[test]
    fn query_catalog_refuses_a_slot_without_declared_disclosure() {
        let mut undisclosed = slot("cards", "table", "disclosed");
        undisclosed.as_object_mut().unwrap().remove("disclosure");
        let manifest = json!({
            "version": 2, "launch": {"digest": [], "target": "test", "n_place": "0"},
            "entries": [{
                "kind": "query", "module": ["m"], "name": "board",
                "identity": b"\x03app@1/m/board(take u64)->u64".to_vec(),
                "args": Schema::value(json!([6]), vec![]),
                "result": Schema::value(json!([6]), vec![]),
                "args_fp": "1", "result_fp": "2", "slots": [undisclosed],
                "retention": {"tag": "cached"},
            }],
        });
        assert!(Catalog::read(manifest.to_string().as_bytes()).is_err());
    }
}
