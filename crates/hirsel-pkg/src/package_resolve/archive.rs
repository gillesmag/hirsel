use super::*;

/// The archive `hirsel pack` writes for member `id`: its content and every package it
/// reaches, decoded again so the decoder checks the packer.
pub(super) fn assemble(
    published: &BTreeMap<Id, Root>,
    members: &Members,
    encoded: &mut Encoded,
    libraries: &Libraries,
    id: &Id,
) -> Result<(Bytes, PackageArchive), String> {
    let head = member_root(members, encoded, id)?;
    let reached = archive_entries(published, encoded, libraries, head)?;
    let bytes = Bytes::from(PackageArchive::encode(head, &reached)?);
    let toolchain = crate::package_manifest::name::identifier(&id.name);
    let decoded = PackageArchive::decode_as(bytes.clone(), toolchain)?;
    Ok((bytes, decoded))
}

pub(super) fn archive_entries(
    published: &BTreeMap<Id, Root>,
    encoded: &Encoded,
    libraries: &Libraries,
    head: Root,
) -> Result<Libraries, String> {
    let member_content: BTreeMap<_, _> = encoded
        .values()
        .map(|(root, library)| (*root, library))
        .collect();
    let mut pending = VecDeque::from([head]);
    let mut reached = BTreeMap::new();
    while let Some(root) = pending.pop_front() {
        if reached.contains_key(&root) {
            continue;
        }
        let content = member_content
            .get(&root)
            .copied()
            .or_else(|| libraries.get(&root))
            .ok_or_else(|| format!("pack input lacks {root}"))?;
        for (id, recorded) in content.content.edges() {
            if let Some(recorded) = recorded {
                if let Some(effective) = published.get(&id)
                    && *effective != recorded
                {
                    return Err(pack_displaced(
                        &content.content.id,
                        &id,
                        recorded,
                        *effective,
                    ));
                }
                pending.push_back(recorded);
            }
        }
        reached.insert(
            root,
            Library {
                content: content.content.clone(),
                encoded: content.encoded.clone(),
            },
        );
    }
    Ok(reached)
}
