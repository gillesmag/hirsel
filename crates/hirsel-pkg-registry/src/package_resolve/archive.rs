use super::*;
/// The exact archive built from a Git snapshot, decoded again to verify it.
pub(super) fn git_archive(
    published: &BTreeMap<Id, Root>,
    members: &Members,
    encoded: &mut Encoded,
    libraries: &Libraries,
    id: &Id,
) -> Result<(Bytes, PackageArchive), String> {
    let head = member_root(members, encoded, id)?;
    let reached = archive_entries(published, encoded, libraries, head)?;
    let bytes = Bytes::from(PackageArchive::encode(head, &reached, None)?);
    let decoded = PackageArchive::decode_as(bytes.clone(), members[id].is_toolchain())?;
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

/// A member's root by section 6: its member bindings encoded as their roots, after them.
pub(super) fn member_root(
    members: &Members,
    encoded: &mut Encoded,
    id: &Id,
) -> Result<Root, String> {
    let mut pending = vec![(id, false)];
    while let Some((current, ready)) = pending.pop() {
        if encoded.contains_key(current) {
            continue;
        }
        let member = &members[current];
        if crate::package_manifest::name::identifier(&current.name) && !member.is_toolchain() {
            return Err(format!(
                "{}: {current} can only be packed from the invoker's library root",
                member.manifest_path.display()
            ));
        }
        if !ready {
            pending.push((current, true));
            for dep in member.aliases.values() {
                if matches!(member.edges[dep], Edge::Member) {
                    pending.push((dep, false));
                }
            }
            continue;
        }
        member.check_pins()?;
        let mut content = member.content.clone();
        content.bindings = member
            .aliases
            .iter()
            .map(|(alias, id)| {
                let binding = match &member.edges[id] {
                    Edge::Toolchain => Binding::Toolchain,
                    Edge::Member if members[id].is_toolchain() => Binding::Toolchain,
                    Edge::Member => Binding::Exact(encoded[id].0),
                    Edge::Published(pin, _) => Binding::Exact(*pin),
                };
                (alias.clone(), (id.clone(), binding))
            })
            .collect();
        let (root, bytes) = content.inventory()?.encode()?;
        encoded.insert(
            current.clone(),
            (
                root,
                Library {
                    content,
                    encoded: bytes.into(),
                },
            ),
        );
    }
    Ok(encoded[id].0)
}

impl Resolution {
    /// The archive `hirsel pack` writes for member `id`, with the head's publisher documents
    /// captured from the member's directory (G-51).
    pub fn make_archive(&mut self, id: &Id) -> Result<(Bytes, PackageArchive), String> {
        let dir = (self.workspace.members[id].manifest_path.parent()).map(|dir| {
            if dir.as_os_str().is_empty() {
                Path::new(".")
            } else {
                dir
            }
        });
        let head = member_root(&self.workspace.members, &mut self.encoded, id)?;
        let entries = archive_entries(&self.published, &self.encoded, &self.libraries, head)?;
        self.pack_minimums(&entries)?;
        let docs = match dir {
            Some(dir) => crate::package_docs::PackageDocs::capture(dir, head)
                .map_err(|refusal| format!("pack: {}: {refusal}", dir.display()))?,
            None => None,
        };
        let bytes = Bytes::from(PackageArchive::encode(head, &entries, docs.as_ref())?);
        let decoded =
            PackageArchive::decode_as(bytes.clone(), self.workspace.members[id].is_toolchain())?;
        decoded.expect_root(id, head, "pack output")?;
        Ok((bytes, decoded))
    }
}
