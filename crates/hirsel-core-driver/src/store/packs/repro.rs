//! Compare two quiescent builds' stores without comparing their pack layout.
use super::*;
use hirsel_core_ids::ContentHash;
use std::collections::BTreeMap;

fn cache_key(run: &Path) -> io::Result<Option<Key>> {
    let path = run.join("home/state/hirsel/store.key");
    let Some(bytes) = present(fs::read(&path))? else {
        return Ok(None);
    };
    let bytes = bytes
        .try_into()
        .map_err(|_| invalid(&path, "invalid store key"))?;
    Ok(Some(Key::of(&bytes)))
}

fn invalid(path: &Path, reason: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{}: {reason}", path.display()),
    )
}

fn snapshot(root: &Path, key: Option<&Key>) -> io::Result<BTreeMap<Keyed, hpack::Bytes>> {
    let Some(generations) = present(fs::read_dir(root))? else {
        return Ok(BTreeMap::new());
    };
    let mut by_generation = BTreeMap::<u64, Vec<PathBuf>>::new();
    let mut width = None;
    for directory in generations {
        let directory = directory?;
        let Some(generation) = directory
            .file_name()
            .to_str()
            .and_then(|name| name.strip_prefix('g'))
            .and_then(|number| number.parse::<u64>().ok())
        else {
            continue;
        };
        let paths = by_generation.entry(generation).or_default();
        for file in fs::read_dir(directory.path())? {
            let path = file?.path();
            if path
                .extension()
                .is_none_or(|extension| extension != "hpack")
            {
                continue;
            }
            let stem = path
                .file_stem()
                .and_then(|name| name.to_str())
                .unwrap_or_default();
            if !matches!(stem.len(), 32 | 64)
                || !stem.bytes().all(|byte| byte.is_ascii_hexdigit())
                || width.is_some_and(|width| width != stem.len())
            {
                return Err(invalid(&path, "invalid pack name for this store"));
            }
            width = Some(stem.len());
            paths.push(path);
        }
    }
    let mut entries = BTreeMap::<Keyed, (Option<u64>, hpack::Bytes)>::new();
    let product_key = Key::product();
    let (key, visible) = match width {
        None => return Ok(BTreeMap::new()),
        Some(64) => (&product_key, by_generation.len()),
        Some(_) => (
            key.ok_or_else(|| invalid(root, "missing user store key"))?,
            2,
        ),
    };
    for (_, mut paths) in by_generation.into_iter().rev().take(visible) {
        paths.sort_unstable();
        for path in paths.into_iter().rev() {
            let file = hpack::open(&path)?;
            let pack = Pack::open(&file, &path, key)?
                .filter(Pack::well_formed)
                .ok_or_else(|| invalid(&path, "invalid pack index or authenticator"))?;
            for at in 0..pack.rows() {
                let row = pack.row(at);
                let (revision, payload) = pack
                    .entry_revised(at)
                    .ok_or_else(|| invalid(&path, "invalid pack payload"))?;
                let key = ((row.kind, row.name), pack.origin(at));
                match entries.get(&key) {
                    Some((existing_rev, _)) if *existing_rev >= revision => {}
                    _ => {
                        entries.insert(key, (revision, payload));
                    }
                }
            }
        }
    }
    Ok(entries
        .into_iter()
        .map(|(key, (_, payload))| (key, payload))
        .collect())
}

/// Compare the visible (kind, origin, name) to payload maps of fresh, quiescent
/// build stores. Every payload is compared using its bytes.
#[doc(hidden)]
pub fn compare_pack_stores(left: &Path, right: &Path, stores: &[String]) -> io::Result<()> {
    let (left_key, right_key) = (cache_key(left)?, cache_key(right)?);
    let mut compared = 0;
    for store in stores {
        let left_entries = snapshot(&left.join(store), left_key.as_ref())?;
        let right_entries = snapshot(&right.join(store), right_key.as_ref())?;
        for (&key, payload) in &left_entries {
            match right_entries.get(&key) {
                Some(other) if payload.as_ref() == other.as_ref() => {}
                Some(_) => return Err(entry_diff(store, key, "payload differs")),
                None => return Err(entry_diff(store, key, "only in first run")),
            }
        }
        if let Some(&key) = right_entries
            .keys()
            .find(|key| !left_entries.contains_key(key))
        {
            return Err(entry_diff(store, key, "only in second run"));
        }
        compared += left_entries.len();
    }
    if compared == 0 {
        return Err(invalid(left, "no scratch cache entries compared"));
    }
    println!("check-repro: {compared} scratch cache entries match byte for byte");
    Ok(())
}

fn entry_diff(store: &str, ((kind, name), origin): Keyed, reason: &str) -> io::Error {
    io::Error::other(format!(
        "{store}: entry kind {kind}, origin {}, name {}: {reason}",
        ContentHash(origin),
        ContentHash(name),
    ))
}
