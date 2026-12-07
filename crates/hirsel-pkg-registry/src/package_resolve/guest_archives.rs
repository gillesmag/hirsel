//! A declared guest package becomes an ordinary module of the enclosing package.
//! Its byte literal follows the same content, recipe and install paths as written source.
use super::*;
use crate::package_content::{CONTENT_LIMIT, Source};
use crate::package_manifest::name;

type Pins = BTreeSet<(Id, Root)>;

pub(super) fn check(pins: Pins, published: &BTreeMap<Id, Root>) -> Result<(), String> {
    for (id, pin) in pins {
        if let Some(chosen) = published.get(&id)
            && *chosen != pin
        {
            return Err(format!(
                "guest archive binds {id} to {pin}, but the workspace selects {chosen}"
            ));
        }
    }
    Ok(())
}

pub(super) fn expand(
    members: &mut Members,
    selections: &Selections,
    libraries: &Libraries,
    encoded: &mut Encoded,
) -> Result<Pins, Failure> {
    let mut pins = Pins::new();
    let mut done = BTreeSet::new();
    let mut visiting = BTreeSet::new();
    let mut todo: Vec<_> = members
        .iter()
        .filter(|(_, member)| !member.package.guest_archives.is_empty())
        .map(|(id, _)| (id.clone(), false))
        .collect();
    while let Some((id, ready)) = todo.pop() {
        if done.contains(&id) {
            continue;
        }
        let member = &members[&id];
        if !ready {
            if !visiting.insert(id.clone()) {
                return Err(format!("guest archive dependency cycle involving {id}").into());
            }
            todo.push((id, true));
            todo.extend(
                member
                    .edges
                    .keys()
                    .filter(|dep| members.contains_key(*dep))
                    .map(|dep| (dep.clone(), false)),
            );
            continue;
        }
        let mut files = Vec::new();
        for (module, alias) in &member.package.guest_archives {
            let dep = &member.aliases[alias];
            if !name::scoped(&dep.name) {
                return Err(format!(
                    "{id}: guest_archives.{module} requires a packable scoped package, found {dep}"
                )
                .into());
            }
            let head = if members.contains_key(dep) {
                member_root(members, encoded, dep)?
            } else if let Edge::Published(pin, _) = &member.edges[dep] {
                selections.get(dep).map_or(*pin, |(root, _)| *root)
            } else {
                return Err(format!("{id}: guest_archives.{module} has no archive head").into());
            };
            let archive = cached_archive(head, encoded, libraries)?;
            archive.expect_root(dep, head, "guest archive")?;
            pins.extend(
                archive
                    .entries
                    .iter()
                    .map(|(root, library)| (library.content.id.clone(), *root)),
            );
            files.push((
                format!("{module}.hirsel"),
                Source {
                    module: vec![module.clone()],
                    bytes: literal(&archive.embedded_bytes()?)?.into(),
                },
            ));
        }
        members.get_mut(&id).unwrap().content.files.extend(files);
        visiting.remove(&id);
        done.insert(id);
    }
    Ok(pins)
}

fn cached_archive(
    head: Root,
    encoded: &Encoded,
    libraries: &Libraries,
) -> Result<PackageArchive, Failure> {
    let directory = hirsel_config_schema::user_config::CacheDir::GuestArchives.path()?;
    let path = directory.join(hirsel_core_ids::ContentHash(head.0).to_string());
    if let Ok(archive) = PackageArchive::open(&path, false)
        && archive.head == head
    {
        // `cache gc` evicts the least recently used archives first.
        let _ = std::fs::File::open(&path)
            .and_then(|file| file.set_modified(std::time::SystemTime::now()));
        return Ok(archive);
    }
    let entries = archive_entries(&BTreeMap::new(), encoded, libraries, head)?;
    let bytes = Bytes::from(PackageArchive::encode(head, &entries, None)?);
    let archive = PackageArchive::decode_as(bytes.clone(), false)?;
    std::fs::create_dir_all(&directory)?;
    crate::fs::atomic_write(&path, &bytes)?;
    Ok(archive)
}

fn literal(archive: &[u8]) -> Result<Vec<u8>, String> {
    const PREFIX: &[u8] = b"pub fn archive() -> Bytes { b\"";
    const SUFFIX: &[u8] = b"\" }\n";
    const HEX: &[u8] = b"0123456789abcdef";
    let size = PREFIX.len() + archive.len() * 4 + SUFFIX.len();
    if size > CONTENT_LIMIT {
        return Err(format!(
            "guest archive module exceeds the {CONTENT_LIMIT}-byte package content limit"
        ));
    }
    let mut source = Vec::with_capacity(size);
    source.extend_from_slice(PREFIX);
    for &byte in archive {
        source.extend_from_slice(&[
            b'\\',
            b'x',
            HEX[usize::from(byte >> 4)],
            HEX[usize::from(byte & 15)],
        ]);
    }
    source.extend_from_slice(SUFFIX);
    Ok(source)
}
