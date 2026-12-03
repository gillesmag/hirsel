//! Read the proof emitted by Runner's sizing planner for check and deploy.
use hirsel_core_driver::CheckProduct;
use hirsel_core_ids::{DefPath, hex};
use hirsel_sdk::Reader;
use serde_json::{Value, json};

const MAX_OWNERS: usize = 8192;
const MAX_REQUIREMENTS: usize = 129;

pub(crate) struct Evidence {
    pub(crate) json: Value,
    pub(crate) lines: Vec<String>,
    pub(crate) root_limit: Option<u64>,
}

type Error = Box<dyn std::error::Error>;

fn count(r: &mut Reader<'_>, limit: usize) -> Result<usize, Error> {
    let n = r.count()?;
    if n > limit {
        return Err("sizing proof exceeds its row bound".into());
    }
    Ok(n)
}

fn word(r: &mut Reader<'_>) -> Result<Option<u64>, Error> {
    match r.count()? {
        0 => Ok(None),
        1 => Ok(Some(r.word()?)),
        _ => Err("invalid sizing proof option".into()),
    }
}

struct Owner {
    path: String,
    parent: Option<usize>,
    multiplicity: u64,
    own: u64,
    pin: Option<u64>,
    result_width: Option<u64>,
}

impl Owner {
    fn read(r: &mut Reader<'_>, index: usize) -> Result<Self, Error> {
        let path = r.name()?;
        let parent = word(r)?.map(usize::try_from).transpose()?;
        let multiplicity = r.word()?;
        if path.is_empty() || parent.is_some_and(|p| p >= index) || multiplicity == 0 {
            return Err("invalid sizing owner shape".into());
        }
        Ok(Self {
            path,
            parent,
            multiplicity,
            own: r.word()?,
            pin: word(r)?,
            result_width: word(r)?,
        })
    }
}

fn fit(r: &mut Reader<'_>) -> Result<Evidence, Error> {
    let root = r.word()?;
    let profile = ["WebApp", "RealtimeRoom", "MediaEdge"]
        .get(r.count()?)
        .ok_or("unknown sizing profile")?;
    let ladder = r.word()?;
    let floor = r.word()?;
    let total = r.word()?;
    let margin = r.word()?;
    let free = r.word()?;
    if margin != 4096 || free < margin || root.checked_sub(total) != Some(free) || floor > total {
        return Err("invalid sizing balance".into());
    }
    let rows = count(r, MAX_OWNERS)?;
    let owners = (0..rows)
        .map(|index| Owner::read(r, index))
        .collect::<Result<Vec<_>, _>>()?;
    if count(r, MAX_OWNERS)? != rows {
        return Err("sizing proof charge count differs from its owner count".into());
    }
    let mut depth = Vec::with_capacity(rows);
    let mut lines = vec![format!(
        "Sizing {profile} fits {root} B (floor {floor} B, reserved {total} B, margin {margin} B, free {free} B)"
    )];
    let mut tree = Vec::with_capacity(rows);
    for owner in &owners {
        let grant = r.word()?;
        let parent_charge = r.word()?;
        let level = owner.parent.map_or(1, |p| depth[p] + 1);
        depth.push(level);
        let parent = owner.parent.map_or("root", |p| owners[p].path.as_str());
        let source = if owner.pin.is_some() {
            "pinned"
        } else {
            "quoted"
        };
        tree.push(json!({
            "path": owner.path,
            "parent": parent,
            "unit": "bytes",
            "multiplicity": owner.multiplicity.to_string(),
            "grant_bytes": grant.to_string(),
            "parent_charge_bytes": parent_charge.to_string(),
            "fields": {"local_bytes": owner.own.to_string(), "result_bytes": owner.result_width.map(|v| v.to_string())},
            "source": source,
            "lifetime": "concurrent",
        }));
        // Bound indentation independently of the nesting of the reported owners.
        let indent = "  ".repeat(level.min(16));
        lines.push(format!(
            "{indent}{}: {grant} B grant, {parent_charge} B charged to {parent} ({} ×, {source})",
            owner.path, owner.multiplicity
        ));
    }
    let pools = (0..count(r, MAX_OWNERS)?)
        .map(|_| -> Result<Value, Error> {
            let index = usize::try_from(r.word()?)?;
            let owner = owners.get(index).ok_or("sizing pool has no owner")?;
            Ok(json!({
                "path": owner.path,
                "grant_bytes": r.word()?.to_string(),
                "unused_quota_bytes": r.word()?.to_string(),
            }))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let digest = r.bytes()?;
    if digest.len() != 32 {
        return Err("sizing proof digest is not 32 bytes".into());
    }
    let h3 = match r.count()? {
        0 => None,
        1 => {
            let connections = r.count()?;
            let unvalidated = r.count()?;
            let streams = r.word()?;
            let window = r.word()?;
            let stream_window = r.word()?;
            let send = r.word()?;
            let task = r.word()?;
            lines.push(format!(
                "  H3: {connections} connections, {unvalidated} unvalidated, {streams} streams, {window}/{stream_window} B receive windows, {send} B send space, {task} B task grant"
            ));
            Some(
                json!({"connections": connections, "unvalidated": unvalidated,
                "streams": streams.to_string(), "connection_window_bytes": window.to_string(),
                "stream_window_bytes": stream_window.to_string(), "send_bytes": send.to_string(),
                "task_bytes": task.to_string()}),
            )
        }
        _ => return Err("invalid H3 sizing detail".into()),
    };
    let resident = match r.count()? {
        0 => None,
        1 => {
            let limit = r.word()?;
            let cache = r.word()?;
            let writer = r.word()?;
            let readers = r.word()?;
            let dirty = r.word()?;
            let pager = r.word()?;
            let cut = r.word()?;
            lines.push(format!("  Store resident: {limit} B"));
            lines.push(format!(
                "    Cache: {cache} B ({writer} B writer, {readers} B readers)"
            ));
            lines.push(format!(
                "    Dirty: {dirty} B; pager: {pager} B; cut pins: {cut} B"
            ));
            Some(json!({"limit_bytes": limit.to_string(), "cache": {
                "bytes": cache.to_string(), "writer_bytes": writer.to_string(),
                "reader_bytes": readers.to_string()}, "dirty_bytes": dirty.to_string(),
                "pager_bytes": pager.to_string(), "cut_pin_bytes": cut.to_string()}))
        }
        _ => return Err("invalid Store sizing detail".into()),
    };
    Ok(Evidence {
        json: json!({
            "status": "fit", "profile": profile, "ladder": ladder,
            "root_limit_bytes": root.to_string(), "floor_bytes": floor.to_string(),
            "total_bytes": total.to_string(), "margin_bytes": margin.to_string(),
            "free_bytes": free.to_string(), "owners": tree, "pools": pools,
            "proof_digest": hex::encode(&digest), "h3": h3, "store_resident": resident,
        }),
        lines,
        root_limit: Some(root),
    })
}

pub(crate) fn read(raw: &[u8]) -> Result<Evidence, Error> {
    let mut r = Reader::new(raw);
    let evidence = match r.count()? {
        0 => fit(&mut r)?,
        1 => {
            let mut required = Vec::new();
            let mut lines = Vec::new();
            for _ in 0..count(&mut r, MAX_REQUIREMENTS)? {
                let path = r.name()?;
                let input = r.name()?;
                lines.push(format!("{path} requires {input}"));
                required.push(json!({"path": path, "input": input}));
            }
            if required.is_empty() {
                return Err("incomplete sizing proof has no required input".into());
            }
            Evidence {
                json: json!({"status": "requires", "requires": required}),
                lines,
                root_limit: None,
            }
        }
        _ => return Err("unknown sizing evidence tag".into()),
    };
    r.done()?;
    Ok(evidence)
}

pub(crate) fn check(
    product: &CheckProduct,
    entry: &DefPath,
    triple: &str,
    root: Option<u64>,
) -> Result<Evidence, Error> {
    let raw = product.sizing_evidence(entry, triple, root)?;
    read(&raw)
}
