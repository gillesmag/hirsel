use super::*;
use hirsel_sdk::Recovery;

/// Hello for one entry, Welcome, Placed, then one Call at position 0.
/// The Call is sent only once the server has
/// placed the entry under the Describe fingerprints; it is never resent.
pub(super) fn exchange(
    url: &Url,
    frame: &Schema,
    description: &Describe,
    name: &str,
    entry: &Exported,
    argument: Vec<u8>,
    options: &Options,
) -> Result<Value, Error> {
    let local = matches!(
        entry.recovery,
        Some(Recovery::Unrecovered | Recovery::Participating)
    );
    if local && options.stream.is_some() {
        return Err("--stream is unavailable for an unrecovered transaction".into());
    }
    let item_bytes = u32::try_from(argument.len())?
        .checked_add(if local { 20 } else { 36 })
        .ok_or("argument exceeds the Call item limit")?;
    let demand = json!({"calls": 1, "byte_count": item_bytes, "head_bytes": item_bytes});
    let recovery = entry.recovery.map_or_else(
        || json!({"tag": "None"}),
        |policy| json!({"tag": "Some", "value": {"tag": policy.wire_name()}}),
    );
    let timeout = options.timeout;
    let deadline = Instant::now() + timeout;
    let mut session = Session::open(url, deadline)?;
    let want = json!({"identity": hex::encode(&entry.identity), "args_fp": entry.args_fp, "result_fp": entry.result_fp, "recovery": recovery});
    let hello = json!({"tag": "Hello", "values": [{"tag": "None"}, [want], demand]});
    session.send(0x2, &encode(frame, &hello)?)?;
    let mut stream = None;
    let mut slot = None;
    let mut wire_epoch = None;
    let mut grant = (0, 0);
    let mut frame_max = 0;
    let mut sent = false;
    let deadline_ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
    loop {
        let bytes = match session.message() {
            Ok(bytes) => bytes,
            Err(error) if sent => return Err(format!("LocallyUnknown: {error}").into()),
            Err(error) => return Err(error),
        };
        let received = decode(frame, &bytes).map_err(|e| format!("server frame: {e}"))?;
        let (tag, _) = tagged(&received, "server frame")?;
        let values = &received["values"];
        match tag {
            "Welcome" if stream.is_none() => {
                let subject = values[0]["subject"]
                    .as_str()
                    .and_then(hex::decode)
                    .ok_or("Welcome carries an invalid Caller")?;
                if subject.len() > 64 {
                    return Err("Welcome Caller subject exceeds 64 bytes".into());
                }
                let now = values[8].as_u64().ok_or("Welcome has no keyed time")?;
                wire_epoch = values[1].as_u64();
                grant = read_grant(&values[2])?;
                frame_max = values[3].as_u64().ok_or("Welcome has no frame limit")?;
                let (t, n) = match options.stream {
                    Some(id) => id,
                    None => (now, u64::from_le_bytes(random::<8>()?)),
                };
                stream = Some(json!({"t": t, "n": n}));
                let digest =
                    hex::decode(values[5].as_str().unwrap_or_default()).unwrap_or_default();
                let target = values[6].as_str().unwrap_or_default();
                let n_place = values[7].as_u64().unwrap_or_default();
                if !digest.is_empty()
                    && (digest != description.digest
                        || target != description.target
                        || n_place != description.n_place)
                {
                    session.close();
                    return Err(format!(
                        "the server runs release {} ({target}, n_place {n_place}), not the described {} ({}, n_place {}); the call was not sent",
                        hex::encode(&digest),
                        hex::encode(&description.digest),
                        description.target,
                        description.n_place
                    )
                    .into());
                }
            }
            "Placed" if stream.is_some() && !sent => {
                let (placed, _) = tagged(&received["value"], "Placed")?;
                match placed {
                    "Ready" => {
                        slot = received["value"]["value"].as_u64();
                    }
                    "Gone" => {
                        session.close();
                        return Err(format!(
                            "the server does not serve `{name}` with the described identity and fingerprints (args {:016x}, result {:016x}): Placed Gone; the call was not sent",
                            entry.args_fp, entry.result_fp
                        )
                        .into());
                    }
                    other => {
                        session.close();
                        return Err(format!(
                            "Placed {other} is not supported by hirsel call; the call was not sent"
                        )
                        .into());
                    }
                }
            }
            "Credit" if wire_epoch == values[0].as_u64() => {
                let updated = read_grant(&values[1])?;
                if updated.0 >= grant.0 && updated.1 >= grant.1 {
                    grant = updated;
                }
            }
            "Credit" => {}
            "WindowRefused" if wire_epoch == values[0].as_u64() && !sent => {
                session.close();
                return Err(format!("WindowRefused({}, {})", values[1], values[2]).into());
            }
            "Batch" | "Reset" if sent => {
                let index = if tag == "Batch" { 3 } else { 1 };
                let outcomes = &values[index + usize::from(local)];
                if let Some(done) = outcomes.as_array().into_iter().flatten().find(|d| {
                    if local {
                        d["id"] == 1
                    } else {
                        Some(&d["stream"]) == stream.as_ref() && d["p"] == 0
                    }
                }) {
                    session.close();
                    return Ok(done["outcome"].clone());
                }
            }
            "Batch" | "Ended" if stream.is_some() => {}
            other => {
                session.close();
                return Err(format!("server sent {other} out of order").into());
            }
        }
        if let Some(slot) = slot
            && !sent
            && grant.0 != 0
            && grant.1 >= u64::from(item_bytes)
            && frame_max >= u64::from(item_bytes) + 12
        {
            let arg = hex::encode(&argument);
            let values = if local {
                json!([[], [{"id": 1, "slot": slot, "deadline_ms": deadline_ms, "arg": arg}]])
            } else {
                json!([[{"stream": stream, "p": 0, "slot": slot, "deadline_ms": deadline_ms, "arg": arg}], []])
            };
            let call = json!({"tag": "Call", "values": values});
            session
                .send(0x2, &encode(frame, &call)?)
                .map_err(|error| format!("LocallyUnknown: {error}"))?;
            sent = true;
        }
    }
}

fn read_grant(grant: &Value) -> Result<(u64, u64), Error> {
    Ok((
        grant["calls"].as_u64().ok_or("grant has no call total")?,
        grant["byte_count"]
            .as_u64()
            .ok_or("grant has no byte total")?,
    ))
}
