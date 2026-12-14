use super::*;

pub(super) fn blob(out: &mut Vec<u8>, value: &[u8]) {
    out.extend_from_slice(&(value.len() as u32).to_le_bytes());
    out.extend_from_slice(value);
}

pub(super) fn scalar(op: u8) -> Vec<u8> {
    vec![3, 0, 0, 0, 0, op]
}
pub(super) fn entry(module: &str, name: &str) -> Exported {
    exported(
        module,
        name,
        EntryKind::Compute,
        &scalar(6),
        &scalar(6),
        None,
    )
}

pub(super) fn exported(
    module: &str,
    name: &str,
    kind: EntryKind,
    args: &[u8],
    result: &[u8],
    recovery: Option<Recovery>,
) -> Exported {
    let wire = exported_wire(module, name, kind, args, result, recovery);
    Exported::read(&mut Reader::new(&wire)).unwrap()
}

pub(super) fn exported_wire(
    module: &str,
    name: &str,
    kind: EntryKind,
    args: &[u8],
    result: &[u8],
    recovery: Option<Recovery>,
) -> Vec<u8> {
    let mut wire = Vec::new();
    wire.extend_from_slice(&(kind as u32).to_le_bytes());
    blob(
        &mut wire,
        format!("\x03app@1/{module}/{name}(take u64)->u64").as_bytes(),
    );
    blob(&mut wire, args);
    blob(&mut wire, result);
    wire.extend_from_slice(&u32::from(recovery.is_some()).to_le_bytes());
    if let Some(recovery) = recovery {
        wire.extend_from_slice(&(recovery as u32).to_le_bytes());
    }
    wire.extend_from_slice(&8192u64.to_le_bytes());
    wire.extend_from_slice(&u32::from(kind == EntryKind::Query).to_le_bytes());
    if kind == EntryKind::Query {
        wire.extend_from_slice(&0u32.to_le_bytes()); // Reads::Primary
    }
    let (args_fp, result_fp) = if kind == EntryKind::Event {
        (codec_fingerprint(args), codec_fingerprint(result))
    } else {
        (u64::MAX, 7)
    };
    wire.extend_from_slice(&args_fp.to_le_bytes());
    wire.extend_from_slice(&result_fp.to_le_bytes());
    blob(&mut wire, &[1; 32]);
    wire
}

pub(super) fn slot(
    out: &mut Vec<u8>,
    name: &str,
    kind: u32,
    key: &[u8],
    key_json: &[u8],
    row: &[u8],
    disclosed: bool,
) {
    blob(out, name.as_bytes());
    out.extend_from_slice(&kind.to_le_bytes());
    for schema in [key, key_json, row] {
        blob(out, schema);
    }
    out.push(u8::from(disclosed));
}

pub(super) fn query_result(value: u8, count: u32) -> Vec<u8> {
    let mut result = Vec::new();
    blob(&mut result, &scalar(value));
    result.extend_from_slice(&count.to_le_bytes());
    result
}

pub(super) fn room_result(peers: u32, state_max: u32, message_max: u32) -> Vec<u8> {
    let mut result = Vec::new();
    blob(&mut result, &scalar(0));
    blob(&mut result, &0u32.to_le_bytes());
    blob(&mut result, &scalar(3));
    blob(&mut result, &scalar(13));
    for limit in [peers, 0, state_max, message_max] {
        result.extend_from_slice(&limit.to_le_bytes());
    }
    result
}

/// Declares retention, which this Describe layout does not carry.
pub(super) fn retain(entry: &mut Exported, retention: Retention) {
    let (EntryBinding::Query(query)
    | EntryBinding::Room { query, .. }
    | EntryBinding::Event { query, .. }) = &mut entry.binding
    else {
        panic!("only a subscribable entry declares slots");
    };
    query.retention = retention;
}

/// The local board: a disclosed `cards` table, an opaque `comments` table, a pinnable cut and a
/// recovered `move_card`.
pub(super) fn board_entries() -> Vec<Exported> {
    let mut result = query_result(0, 2);
    for name in ["cards", "comments"] {
        slot(
            &mut result,
            name,
            0,
            &[4, 0, 0, 0, 0, 6],
            &scalar(6),
            &scalar(13),
            name == "cards",
        );
    }
    let mut cards = exported(
        "kanban",
        "cards",
        EntryKind::Query,
        &scalar(0),
        &result,
        None,
    );
    retain(&mut cards, Retention::Pinnable { max_bytes: 1048576 });
    let move_card = exported(
        "kanban",
        "move_card",
        EntryKind::Transact,
        &scalar(6),
        &scalar(6),
        Some(Recovery::Recovered),
    );
    vec![cards, move_card]
}
