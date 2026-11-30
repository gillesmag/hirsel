use super::{
    CollectionKind, DeclaredCollection, Describe, EntryKind, Error, Exported, ExportedSlot, Hook,
    HookRole, HttpBinding, Reader, Recovery, SlotKind,
};
use sha2::{Digest, Sha256};

const DESCRIBE_MAGIC: usize = u32::MAX as usize;

pub(super) fn read_slot(r: &mut Reader<'_>) -> Result<ExportedSlot, Error> {
    Ok(ExportedSlot {
        name: r.name()?,
        kind: SlotKind::try_from(r.count()? as u32)?,
        key: r.bytes()?,
        key_json: r.bytes()?,
        value: r.bytes()?,
    })
}

fn check_describe_layout(r: &mut Reader<'_>) -> Result<u32, Error> {
    let found = if r.count()? == DESCRIBE_MAGIC {
        r.count()? as u32
    } else {
        0
    };
    hirsel_core_ids::launch::check_describe_version(found)?;
    Ok(found)
}

impl Describe {
    pub fn read(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader { bytes, at: 0 };
        let description = Self::read_from(&mut r)?;
        r.done()?;
        Ok(description)
    }

    pub fn read_from(r: &mut Reader<'_>) -> Result<Self, Error> {
        Self::read_projected(r, None)
    }

    pub fn read_with_identity(bytes: &[u8]) -> Result<(Self, [u8; 32]), Error> {
        let mut r = Reader { bytes, at: 0 };
        let mut hash = Sha256::new();
        hash.update(b"\x12hirsel.identity.v1");
        let description = Self::read_projected(&mut r, Some(&mut hash))?;
        r.done()?;
        if description.revision.len() != 32 || description.digest.len() != 32 {
            return Err("Unknown release or executable identity".into());
        }
        Ok((description, hash.finalize().into()))
    }

    fn read_projected(
        r: &mut Reader<'_>,
        mut identity: Option<&mut Sha256>,
    ) -> Result<Self, Error> {
        let layout = check_describe_layout(r)?;
        let digest = r.bytes()?;
        let target = r.name()?;
        let n_place = r.word()?;
        let revision_start = r.at;
        let revision = r.bytes()?;
        let exports_start = r.at;
        let n = r.count()?;
        let count = &r.bytes[exports_start..r.at];
        let mut slots_wire = Vec::new();
        if let Some(hash) = identity.as_mut() {
            hash.update(&r.bytes[revision_start..exports_start]);
            hash.update(n_place.to_le_bytes());
            hash.update(count);
        }
        let mut exported = Vec::new();
        for _ in 0..n {
            let export_start = r.at;
            let kind = EntryKind::try_from(r.count()? as u32)?;
            let identity_bytes = r.bytes()?;
            let args = r.bytes()?;
            let result = r.bytes()?;
            let recovery = match (kind, r.count()?) {
                (EntryKind::Transact, 1) => Some(match r.count()? {
                    0 => Recovery::Recovered,
                    1 => Recovery::Unrecovered,
                    2 => Recovery::Participating,
                    _ => return Err("Malformed: reply recovery".into()),
                }),
                (EntryKind::Transact, _) | (_, 1..) => {
                    return Err("Malformed: entry recovery option".into());
                }
                (_, 0) => None,
            };
            let mut entry = Exported {
                kind,
                identity: identity_bytes,
                args,
                result,
                recovery,
                reply_max: r.word()?,
                args_fp: r.word()?,
                result_fp: r.word()?,
                revision: r.bytes()?,
                slots: Vec::new(),
                value: Vec::new(),
            };
            let slots_start = r.at;
            if let Some(hash) = identity.as_mut() {
                hash.update(&r.bytes[export_start..slots_start]);
            }
            for _ in 0..r.count()? {
                entry.slots.push(read_slot(r)?);
            }
            if identity.is_some() {
                slots_wire.push(&r.bytes[slots_start..r.at]);
            }
            entry.value = r.bytes()?;
            match kind {
                EntryKind::Event => drop(entry.event_schemas()?),
                EntryKind::Query | EntryKind::Room => {}
                EntryKind::Compute | EntryKind::Transact | EntryKind::Granted => {
                    if !entry.slots.is_empty() || !entry.value.is_empty() {
                        return Err("Malformed: call entry carries query schemas".into());
                    }
                }
            }
            exported.push(entry);
        }
        let mut tables = Vec::new();
        for _ in 0..r.count()? {
            tables.push(DeclaredCollection {
                name: r.name()?,
                id: r.count()? as u32,
                owner: r.count()? as u32,
                kind: CollectionKind::try_from(r.byte()?)?,
            });
        }
        let bindings_start = r.at;
        let mut bindings = Vec::new();
        for _ in 0..r.count()? {
            bindings.push(HttpBinding::read(r)?);
        }
        let hooks_start = r.at;
        let mut hooks = Vec::new();
        if layout == hirsel_core_ids::launch::DESCRIBE_HOOKS_VERSION {
            let count = r.count()?;
            if !(1..=2).contains(&count) {
                return Err("Malformed: session hook count".into());
            }
            for _ in 0..count {
                let role = HookRole::try_from(r.count()? as u32)?;
                // Two hooks are connect then disconnect.
                if hooks.last().is_some_and(|first: &Hook| {
                    (first.role, role) != (HookRole::Connect, HookRole::Disconnect)
                }) {
                    return Err("Malformed: session hook role".into());
                }
                let hook = Hook {
                    role,
                    identity: r.bytes()?,
                    revision: r.bytes()?,
                    byte_limit: r.word()?,
                    step_limit: r.word()?,
                };
                if hook.identity.is_empty() || hook.byte_limit == 0 || hook.step_limit == 0 {
                    return Err("Malformed: session hook identity or bounds".into());
                }
                hooks.push(hook);
            }
        }
        if let Some(hash) = identity {
            hash.update(&r.bytes[bindings_start..hooks_start]);
            hash.update(count);
            for slots in slots_wire {
                hash.update(slots);
            }
            hash.update(&r.bytes[hooks_start..r.at]);
        }
        Ok(Self {
            digest,
            target,
            n_place,
            revision,
            exported,
            tables,
            bindings,
            hooks,
        })
    }
}
