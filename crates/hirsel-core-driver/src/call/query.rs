use super::exchange::{EntryRequest, Placed, locally_unknown};
use super::*;

pub(super) struct Query<'a> {
    placed: Placed<'a>,
    entry: &'a Entry,
    argument: String,
    sub: u32,
    complete: bool,
    needs_resubscribe: bool,
    ended: bool,
    version: u64,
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
        let mut query = Self {
            placed: request.place(0)?,
            entry: request.entry,
            argument: hex::encode(argument),
            sub: 0,
            complete: false,
            needs_resubscribe: false,
            ended: false,
            version: 0,
        };
        query.subscribe()?;
        Ok(query)
    }

    fn subscribe(&mut self) -> Result<(), Error> {
        let subscribe = json!({"tag": "Subscribe", "values": [
            self.sub, self.placed.slot, self.argument, {"tag": "None"}
        ]});
        self.placed.check_frame(&subscribe)?;
        self.placed.send(&subscribe)
    }

    pub fn next(&mut self) -> Result<Value, Error> {
        if self.needs_resubscribe {
            self.needs_resubscribe = false;
            if let Err(error) = self.subscribe() {
                self.ended = true;
                return Ok(locally_unknown(error));
            }
        }
        loop {
            let received = match self.placed.receive() {
                Ok(received) => received,
                Err(error) => {
                    self.ended = true;
                    return Ok(locally_unknown(error));
                }
            };
            let (tag, _) = tagged(&received, "server frame")?;
            let values = &received["values"];
            match tag {
                "Batch" => {
                    let version = values[0].as_u64().ok_or("Batch has no version")?;
                    if version < self.version {
                        return Err("Batch version went backwards".into());
                    }
                    let group = values[2].as_array().ok_or("Batch has no groups")?;
                    let complete = values[1].as_array().ok_or("Batch has no complete IDs")?;
                    if group.is_empty() && complete.is_empty() {
                        continue;
                    }
                    let [group] = group.as_slice() else {
                        return Err("Batch has more than one query group".into());
                    };
                    if group["sub"] != self.sub
                        || (!complete.is_empty() && complete.as_slice() != [json!(self.sub)])
                    {
                        return Err("Batch names an unexpected subscription".into());
                    }
                    let complete = !complete.is_empty();
                    if !complete && !self.complete {
                        return Err("query received a delta before its complete image".into());
                    }
                    let line = self.cut(group, version, complete)?;
                    self.version = version;
                    self.complete = true;
                    self.placed.follow();
                    return Ok(line);
                }
                "Reset" => {
                    let version = values[0].as_u64().ok_or("Reset has no version")?;
                    if version < self.version {
                        return Err("Reset version went backwards".into());
                    }
                    self.version = version;
                    self.sub = self
                        .sub
                        .checked_add(1)
                        .ok_or("subscription IDs exhausted")?;
                    self.complete = false;
                    self.placed.wait_for_image();
                    self.needs_resubscribe = true;
                    return Ok(json!({"tag": "Reset", "version": version}));
                }
                "Ended" if values[0] == self.sub => {
                    self.ended = true;
                    return Ok(values[1].clone());
                }
                "Credit" => {}
                other => return Err(format!("unexpected {other} in query subscription").into()),
            }
        }
    }

    fn cut(&self, group: &Value, version: u64, complete: bool) -> Result<Value, Error> {
        let rows = group["rows"].as_array().ok_or("group has no rows")?;
        let rows = rows.iter().map(|row| {
            let index = row["slot"].as_u64().ok_or("row has no slot")?;
            let slot = self.entry.slots.get(usize::try_from(index)?).ok_or("unknown row slot")?;
            let key = row["key"].as_str().ok_or("row has no key")?
                .get(8..).ok_or("row key lacks its collection prefix")?;
            let (tag, _) = tagged(&row["value"], "row value")?;
            let value = match tag {
                "Some" => json!({"tag": "Some", "value": decode(&slot.value, &wire_bytes(&row["value"]["value"])?)?}),
                "None" if !complete => json!({"tag": "None"}),
                _ => return Err("invalid row value in query group".into()),
            };
            Ok(json!({"slot": slot.name, "key": key, "value": value}))
        }).collect::<Result<Vec<_>, Error>>()?;
        let value = wire_bytes(&group["value"])?;
        let mut line =
            json!({"tag": "Cut", "version": version, "complete": complete, "rows": rows});
        if complete || !value.is_empty() {
            line["value"] = decode(&self.entry.result, &value)?;
        }
        Ok(line)
    }
}

impl Query<'_> {
    pub fn ended(&self) -> bool {
        self.ended
    }
}

impl Drop for Query<'_> {
    fn drop(&mut self) {
        self.placed.close();
    }
}
