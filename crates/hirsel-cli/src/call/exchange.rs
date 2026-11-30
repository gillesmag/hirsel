use super::*;
use hirsel_sdk::Recovery;

pub(super) struct EntryRequest<'a> {
    pub url: &'a Url,
    pub frame: &'a Schema,
    pub launch: &'a Launch,
    pub entry: &'a Entry,
    pub timeout: Duration,
    pub credential: Option<&'a [u8]>,
    pub cancel: Option<Cancel>,
}

/// Closes a session from another thread. A session opened after cancellation
/// closes at once.
#[derive(Clone, Default)]
pub(super) struct Cancel(
    pub(super) std::sync::Arc<std::sync::Mutex<(bool, Option<std::net::TcpStream>)>>,
);

impl Cancel {
    pub fn cancel(&self) {
        let mut state = self.0.lock().unwrap_or_else(|poison| poison.into_inner());
        state.0 = true;
        if let Some(stream) = &state.1 {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    }

    fn attach(&self, session: &Session) -> Result<(), Error> {
        let mut state = self.0.lock().unwrap_or_else(|poison| poison.into_inner());
        if state.0 {
            return Err("cancelled".into());
        }
        state.1 = Some(session.stream.try_clone()?);
        Ok(())
    }
}

pub(super) struct Placed<'a> {
    session: Session,
    frame: &'a Schema,
    pub slot: u64,
    now: u64,
    epoch: u64,
    grant: (u64, u64),
    frame_max: u64,
    timeout: Duration,
}

#[derive(Debug)]
struct SubjectTooLong {
    limit: u64,
    actual: u64,
}

impl std::fmt::Display for SubjectTooLong {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Caller subject is {} bytes, limit is {}",
            self.actual, self.limit
        )
    }
}

impl std::error::Error for SubjectTooLong {}

impl<'a> EntryRequest<'a> {
    pub fn place(&self, item_bytes: u32) -> Result<Placed<'a>, Error> {
        let entry = self.entry;
        let args_fp = entry.args_fp.parse::<u64>()?;
        let result_fp = entry.result_fp.parse::<u64>()?;
        let recovery = entry.recovery.map_or_else(
            || json!({"tag": "None"}),
            |policy| json!({"tag": "Some", "value": {"tag": policy.wire_name()}}),
        );
        let token = self.credential.map_or_else(
            || json!({"tag": "None"}),
            |bytes| json!({"tag": "Some", "value": hex::encode(bytes)}),
        );
        let want = json!({"identity": hex::encode(&entry.identity), "args_fp": args_fp, "result_fp": result_fp, "recovery": recovery});
        let demand = json!({"calls": u32::from(item_bytes != 0), "byte_count": item_bytes, "head_bytes": item_bytes});
        let hello = json!({"tag": "Hello", "values": [token, [want], demand]});
        let mut session = Session::open(self.url, Instant::now() + self.timeout)?;
        if let Some(cancel) = &self.cancel {
            cancel.attach(&session)?;
        }
        session.send(0x2, &encode(self.frame, &hello)?)?;
        let welcome = receive(&mut session, self.frame)?;
        if welcome["tag"] == "SubjectTooLong" {
            let counts = &welcome["values"];
            return Err(SubjectTooLong {
                limit: counts[0].as_u64().ok_or("missing subject limit")?,
                actual: counts[1].as_u64().ok_or("missing subject length")?,
            }
            .into());
        }
        if welcome["tag"] != "Welcome" {
            return Err(format!("expected Welcome, received {}", welcome["tag"]).into());
        }
        let values = &welcome["values"];
        if wire_bytes(&values[0]["subject"])?.len() > 64 {
            return Err("Welcome Caller subject exceeds 64 bytes".into());
        }
        let digest = wire_bytes(&values[5])?;
        let target = values[6].as_str().ok_or("Welcome has no target")?;
        let n_place = values[7].as_u64().ok_or("Welcome has no n_place")?;
        if !digest.is_empty()
            && (digest != self.launch.digest
                || target != self.launch.target
                || n_place != self.launch.n_place.parse::<u64>()?)
        {
            session.close();
            return Err(format!(
                "the server runs release {} ({target}, n_place {n_place}), not the described {} ({}, n_place {}); the call was not sent",
                hex::encode(&digest),
                hex::encode(&self.launch.digest),
                self.launch.target,
                self.launch.n_place
            )
            .into());
        }
        let mut placed = Placed {
            session,
            frame: self.frame,
            slot: 0,
            now: values[8].as_u64().ok_or("Welcome has no keyed time")?,
            epoch: values[1].as_u64().ok_or("Welcome has no epoch")?,
            grant: read_grant(&values[2])?,
            frame_max: values[3].as_u64().ok_or("Welcome has no frame limit")?,
            timeout: self.timeout,
        };
        loop {
            let received = placed.receive()?;
            match received["tag"].as_str() {
                Some("Placed") => {
                    let location = &received["value"];
                    let (tag, _) = tagged(location, "Placed")?;
                    if tag == "Ready" {
                        placed.slot = location["value"].as_u64().ok_or("Placed has no slot")?;
                        return Ok(placed);
                    }
                    let refusal = if tag == "Gone" {
                        format!(
                            "the server does not serve `{}` with the described identity and fingerprints (args {args_fp:016x}, result {result_fp:016x}): Placed Gone; the call was not sent",
                            entry.path()
                        )
                    } else {
                        format!("Placed {tag} is unsupported; the call was not sent")
                    };
                    placed.close();
                    return Err(refusal.into());
                }
                Some("Credit") => placed.credit(&received["values"])?,
                Some("WindowRefused") if received["values"][0] == placed.epoch => {
                    return Err(window_refused(&received["values"]));
                }
                _ => return Err(format!("expected Placed, received {}", received["tag"]).into()),
            }
        }
    }
}

impl Placed<'_> {
    pub fn receive(&mut self) -> Result<Value, Error> {
        receive(&mut self.session, self.frame)
    }

    pub fn send(&mut self, message: &Value) -> Result<(), Error> {
        self.session.send(0x2, &encode(self.frame, message)?)
    }

    pub fn check_frame(&self, message: &Value) -> Result<(), Error> {
        if encode(self.frame, message)?.len() as u64 > self.frame_max {
            return Err("request exceeds the server frame limit".into());
        }
        Ok(())
    }

    pub fn wait_for_image(&mut self) {
        self.session.deadline = Some(Instant::now() + self.timeout);
    }

    pub fn follow(&mut self) {
        self.session.deadline = None;
    }

    pub fn close(&mut self) {
        self.session.close();
    }

    fn credit(&mut self, values: &Value) -> Result<(), Error> {
        if values[0] == self.epoch {
            let updated = read_grant(&values[1])?;
            if updated.0 >= self.grant.0 && updated.1 >= self.grant.1 {
                self.grant = updated;
            }
        }
        Ok(())
    }
}

fn receive(session: &mut Session, frame: &Schema) -> Result<Value, Error> {
    let bytes = session.message()?;
    decode(frame, &bytes).map_err(|e| format!("server frame: {e}").into())
}

/// Send a Call exactly once after placement and credit. A reply may be unavailable
/// even when the Place has applied the call.
pub(super) fn exchange(
    request: EntryRequest<'_>,
    argument: &[u8],
    stream: Option<(u64, u64)>,
) -> Result<Value, Error> {
    let local = matches!(
        request.entry.recovery,
        Some(Recovery::Unrecovered | Recovery::Participating)
    );
    if local && stream.is_some() {
        return Err("--stream is unavailable for an unrecovered transaction".into());
    }
    let item_bytes = u32::try_from(argument.len())?
        .checked_add(if local { 20 } else { 36 })
        .ok_or("argument exceeds the Call item limit")?;
    let mut placed = request.place(item_bytes)?;
    let stream = if local {
        Value::Null
    } else {
        let (t, n) = match stream {
            Some(id) => id,
            None => (placed.now, u64::from_le_bytes(random::<8>()?)),
        };
        json!({"t": t, "n": n})
    };
    let deadline_ms = u32::try_from(request.timeout.as_millis()).unwrap_or(u32::MAX);
    let mut sent = false;
    loop {
        if !sent
            && placed.grant.0 != 0
            && placed.grant.1 >= u64::from(item_bytes)
            && placed.frame_max >= u64::from(item_bytes) + 12
        {
            let slot = placed.slot;
            let arg = hex::encode(argument);
            let values = if local {
                json!([[], [{"id": 1, "slot": slot, "deadline_ms": deadline_ms, "arg": arg}]])
            } else {
                json!([[{"stream": stream, "p": 0, "slot": slot, "deadline_ms": deadline_ms, "arg": arg}], []])
            };
            let bytes = encode(placed.frame, &json!({"tag": "Call", "values": values}))?;
            if let Err(error) = placed.session.send(0x2, &bytes) {
                return Ok(locally_unknown(error));
            }
            sent = true;
        }
        let received = match placed.receive() {
            Ok(received) => received,
            Err(error) if sent => return Ok(locally_unknown(error)),
            Err(error) => return Err(error),
        };
        let (tag, _) = tagged(&received, "server frame")?;
        let values = &received["values"];
        match tag {
            "Credit" => placed.credit(values)?,
            "WindowRefused" if values[0] == placed.epoch && !sent => {
                placed.close();
                return Err(window_refused(values));
            }
            "Batch" | "Reset" if sent => {
                let index = if tag == "Batch" { 2 } else { 1 };
                let outcomes = &values[index + usize::from(local)];
                if let Some(done) = outcomes.as_array().into_iter().flatten().find(|d| {
                    if local {
                        d["id"] == 1
                    } else {
                        d["stream"] == stream && d["p"] == 0
                    }
                }) {
                    placed.close();
                    let mut fate = done["outcome"].clone();
                    fate["deliveryVersion"] = values[0].clone();
                    return Ok(fate);
                }
            }
            "Batch" | "Ended" => {}
            other => {
                placed.close();
                let error = format!("server sent {other} out of order");
                return if sent {
                    Ok(locally_unknown(error))
                } else {
                    Err(error.into())
                };
            }
        }
    }
}

pub(super) fn locally_unknown(error: impl std::fmt::Display) -> Value {
    json!({"tag": "LocallyUnknown", "reason": error.to_string()})
}

fn window_refused(values: &Value) -> Error {
    format!("WindowRefused({}, {})", values[1], values[2]).into()
}

fn read_grant(grant: &Value) -> Result<(u64, u64), Error> {
    Ok((
        grant["calls"].as_u64().ok_or("grant has no call total")?,
        grant["byte_count"]
            .as_u64()
            .ok_or("grant has no byte total")?,
    ))
}
