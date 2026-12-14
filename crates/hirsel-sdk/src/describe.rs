use super::{
    CollectionKind, DeclaredCollection, Describe, Disclosure, EntryKind, Error, Exported, Hook,
    HookRole, HttpBinding, QuerySlot, Reader, Reads, Recovery, Retention, Schema, SlotKind,
    binding::{EntryBinding, QueryBinding, RoomBinding},
    codec_fingerprint,
};
use hirsel_core_ids::launch::{MAX_SIZING_DECLARATION, SIZING_DECLARATION_VERSION};
use sha2::{Digest, Sha256};

const DESCRIBE_MAGIC: usize = u32::MAX as usize;

// This Describe layout carries no retention declaration, so every query result keeps the default
// Cached retention.
const DECLARED_RETENTION: Retention = Retention::Cached;

impl Exported {
    pub(super) fn read(r: &mut Reader<'_>) -> Result<Self, Error> {
        let kind = EntryKind::try_from(r.count()? as u32)?;
        let identity_bytes = r.bytes()?;
        let args = r.blob()?;
        let result = r.blob()?;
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
        let reply_max = r.word()?;
        let reads = match (kind, r.count()?) {
            (EntryKind::Query, 1) => Some(match r.count()? {
                0 => Reads::Primary,
                1 => Reads::Follower(r.word()?),
                _ => return Err("Malformed: query reads".into()),
            }),
            (EntryKind::Query, _) | (_, 1..) => {
                return Err("Malformed: entry reads option".into());
            }
            (_, 0) => None,
        };
        let args_fp = r.word()?;
        let result_fp = r.word()?;
        let revision = r.bytes()?;
        if kind == EntryKind::Event
            && (args_fp != codec_fingerprint(args) || result_fp != codec_fingerprint(result))
        {
            return Err("Malformed: event schema fingerprint".into());
        }
        let binding = read_result(kind, recovery, result)?;
        let args = Schema::read(args)?;
        if args.is_key() || binding.result().is_key() {
            return Err("Malformed: entry needs value schemas".into());
        }
        Ok(Self {
            identity: identity_bytes,
            reply_max,
            reads,
            revision,
            args_fp,
            result_fp,
            args,
            binding,
        })
    }
}

fn read_result(
    kind: EntryKind,
    recovery: Option<Recovery>,
    bytes: &[u8],
) -> Result<EntryBinding, Error> {
    let mut r = Reader::new(bytes);
    let binding = match kind {
        EntryKind::Compute => {
            return Ok(EntryBinding::Compute {
                result: Schema::read(bytes)?,
            });
        }
        EntryKind::Granted => {
            return Ok(EntryBinding::Granted {
                result: Schema::read(bytes)?,
            });
        }
        EntryKind::Transact => {
            return Ok(EntryBinding::Transact {
                result: Schema::read(bytes)?,
                recovery: recovery.ok_or("Malformed: entry recovery option")?,
            });
        }
        EntryKind::Query => {
            let value = Schema::read(r.blob()?)?;
            EntryBinding::Query(QueryBinding {
                value,
                slots: read_slots(&mut r)?,
                retention: DECLARED_RETENTION,
            })
        }
        EntryKind::Room => {
            let value = Schema::read(r.blob()?)?;
            let mut slots = Reader::new(r.blob()?);
            let rows = read_slots(&mut slots)?;
            slots.done()?;
            let state = Schema::read(r.blob()?)?;
            let message = Schema::read(r.blob()?)?;
            if state.is_key() || message.is_key() {
                return Err("Malformed: room state and message need value schemas".into());
            }
            EntryBinding::Room {
                query: QueryBinding {
                    value,
                    slots: rows,
                    retention: DECLARED_RETENTION,
                },
                room: RoomBinding {
                    state,
                    message,
                    peers: r.count()? as u32,
                    spokes: r.count()? as u32,
                    state_max: r.count()? as u32,
                    message_max: r.count()? as u32,
                },
            }
        }
        EntryKind::Event => {
            if r.blob()? != b"hirsel.event.v1" {
                return Err("Malformed: event domain".into());
            }
            let value = Schema::read(r.blob()?)?;
            let slots = read_slots(&mut r)?;
            let payload = Schema::read(r.blob()?)?;
            if payload.is_key() {
                return Err("Malformed: event payload needs a value schema".into());
            }
            EntryBinding::Event {
                query: QueryBinding {
                    value,
                    slots,
                    retention: DECLARED_RETENTION,
                },
                payload,
            }
        }
    };
    r.done()?;
    Ok(binding)
}

fn read_slots(r: &mut Reader<'_>) -> Result<Vec<QuerySlot>, Error> {
    let mut slots = Vec::new();
    for _ in 0..r.count()? {
        let name = r.name()?;
        let kind = SlotKind::try_from(r.count()? as u32)?;
        let key_bytes = r.blob()?;
        let key = match kind {
            SlotKind::Cell if key_bytes.is_empty() => Schema::read(&[4, 0, 0, 0, 0, 0])?,
            SlotKind::Cell => return Err("Malformed: cell slot carries a key schema".into()),
            SlotKind::Table | SlotKind::Log | SlotKind::Groups | SlotKind::SeqTable => {
                Schema::read(key_bytes)?
            }
        };
        let key_json = Schema::read(r.blob()?)?;
        let row = Schema::read(r.blob()?)?;
        let disclosure = match r.byte()? {
            0 => Disclosure::Opaque,
            1 => Disclosure::Disclosed,
            _ => return Err("Malformed: slot disclosure".into()),
        };
        if !key.is_key() || row.is_key() || key_json.is_key() {
            return Err("Malformed: slot needs an ordered key schema and a value schema".into());
        }
        slots.push(QuerySlot {
            kind,
            key_json,
            name,
            key,
            row,
            disclosure,
        });
    }
    Ok(slots)
}

fn check_describe_layout(r: &mut Reader<'_>) -> Result<(), Error> {
    let found = if r.count()? == DESCRIBE_MAGIC {
        r.count()? as u32
    } else {
        0
    };
    Ok(hirsel_core_ids::launch::check_describe_version(found)?)
}

impl Describe {
    pub fn read(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(bytes);
        let description = Self::read_from(&mut r)?;
        r.done()?;
        Ok(description)
    }

    pub fn read_from(r: &mut Reader<'_>) -> Result<Self, Error> {
        Self::read_projected(r, None)
    }

    pub fn read_with_identity(bytes: &[u8]) -> Result<(Self, [u8; 32]), Error> {
        let mut r = Reader::new(bytes);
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
        check_describe_layout(r)?;
        let digest = r.bytes()?;
        let target = r.name()?;
        let n_place = r.word()?;
        let revision_start = r.at;
        let revision = r.bytes()?;
        let exports_start = r.at;
        let n = r.count()?;
        if let Some(hash) = identity.as_mut() {
            hash.update(&r.bytes[revision_start..exports_start]);
            hash.update(n_place.to_le_bytes());
        }
        let mut exported = Vec::new();
        for _ in 0..n {
            exported.push(Exported::read(r)?);
        }
        if let Some(hash) = identity.as_mut() {
            hash.update(&r.bytes[exports_start..r.at]);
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
        let mut hooks = Vec::new();
        let n_hooks = r.count()?;
        if n_hooks > 2 {
            return Err("Malformed: session hook count".into());
        }
        for _ in 0..n_hooks {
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
        let mut host_entries = Vec::new();
        for _ in 0..r.count()? {
            let direction = match r.count()? {
                0 => super::HostDirection::ToHub,
                1 => super::HostDirection::FromHub,
                _ => return Err("Malformed: host export direction".into()),
            };
            let entry = hirsel_core_ids::launch::HubEntryBinding {
                name: r.name()?,
                key: r.bytes()?,
                args: r.bytes()?,
                result: r.bytes()?,
                bytes_max: r.word()?,
                steps: r.word()?,
                reply_max: r.word()?,
            };
            let name = entry.name.as_bytes();
            if name.len() > 64
                || !name.first().is_some_and(u8::is_ascii_lowercase)
                || !name
                    .iter()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
                || entry.key.len() <= 17
                || entry.key.last() != Some(&0)
                || entry.bytes_max == 0
                || entry.steps == 0
                || entry.reply_max > 65536
            {
                return Err("Malformed: Hub entry name, key or bounds".into());
            }
            let suffix = &entry.key[entry.key.len() - 17..];
            if suffix[..8] != super::codec_fingerprint(&entry.args).to_le_bytes()
                || suffix[8..16] != super::codec_fingerprint(&entry.result).to_le_bytes()
            {
                return Err("Malformed: Hub entry schema fingerprint".into());
            }
            host_entries.push(super::HostExport {
                direction,
                entry,
                revision: r.bytes()?,
            });
        }
        let mut names = std::collections::HashSet::new();
        let mut keys: std::collections::HashSet<_> =
            exported.iter().map(Exported::placement_key).collect();
        for host in &host_entries {
            if !names.insert(&host.entry.name) || !keys.insert(host.entry.key.clone()) {
                return Err("Malformed: duplicate Hub entry".into());
            }
        }
        if let Some(hash) = identity {
            hash.update(&r.bytes[bindings_start..r.at]);
        }
        let sizing = read_sizing_declaration(r)?;
        let describe = Self {
            digest,
            target,
            n_place,
            revision,
            exported,
            tables,
            bindings,
            hooks,
            host_entries,
            sizing,
        };
        describe.export_keys()?;
        Ok(describe)
    }
}

fn read_sizing_declaration(r: &mut Reader<'_>) -> Result<Option<Vec<u8>>, Error> {
    match r.count()? {
        0 => Ok(None),
        1 => {
            let length = r.count()?;
            if length > MAX_SIZING_DECLARATION {
                return Err("Malformed: sizing declaration exceeds its byte bound".into());
            }
            let raw = r.take(length)?;
            let version = Reader::new(raw).count()?;
            if version != SIZING_DECLARATION_VERSION as usize {
                return Err(format!(
                    "UnsupportedSizingDeclarationVersion({version}, {SIZING_DECLARATION_VERSION})"
                )
                .into());
            }
            Ok(Some(raw.to_vec()))
        }
        _ => Err("Malformed: sizing declaration option".into()),
    }
}
