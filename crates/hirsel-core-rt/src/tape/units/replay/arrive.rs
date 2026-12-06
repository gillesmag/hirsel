//! A word that arrives in a replaying unit inside a value, a helper's entry,
//! its result or an item, made from its recorded part (docs/recording.md,
//! "Handle snapshots"). It takes the receiving unit's next object ordinal, as
//! the recorder numbered it there. A `Secret` or `KeyShare` arrives with no
//! bytes and no charge, as do the other media handles: replay takes their
//! key-dependent operations from the tape. A `KeyShare` back in the unit that
//! paid it holds that unit's charge again. A
//! granted capability arrives as a grant of the receiving unit's registry on
//! its own cell, so its operations are that unit's.
use super::super::super::*;
use super::Unpacked;
use hirsel_core_layout::cross::{CAPABILITY, CLIENT, FUNCTION, MEDIA, SECRET, SHARED, SOCKET};
use hirsel_core_net::{SecretPolicy, key_agreement::Group};
use hirsel_rt_host::host_file::{Registry, RunGrants};
use hirsel_rt_host::secret::{Made, Origin};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// Where a value arrives: the receiving unit's registry, if it has host
/// files, and the cell and generation of its tape.
#[derive(Clone, Copy)]
pub(in crate::tape) struct Receiver<'a> {
    pub(in crate::tape) registry: Option<&'a Registry>,
    pub(in crate::tape) stream: u32,
    pub(in crate::tape) provider: Provider,
    pub(in crate::tape) generation: u32,
}

/// The word of one owner part of `kind`, read from `c`: a function's code
/// word, a granted capability's new grant, a `Secret`'s new designation in
/// the run's secrets, or an arriving media handle with no key.
pub(in crate::tape) fn word(
    live: &mut Live,
    at: Receiver<'_>,
    kind: u64,
    c: &mut format::Cursor<'_>,
) -> Result<u64, Unpacked> {
    let grants = at.registry.map(Registry::run_grants);
    match (kind, c.u8()?) {
        (FUNCTION, 2) => {
            let identity = c.bytes()?;
            run::identities::code_of(identity).ok_or(Unpacked::MissingCode)
        }
        (SECRET, 1) => {
            if c.u8()? != 7 || c.varint()? != live.unit_object() {
                return Err(Unpacked::Layout);
            }
            let made = c.u8()?;
            let stream = c.u32()?;
            let ordinal = c.varint()?;
            let made = match made {
                0 => Made::Granted(ordinal),
                1 => Made::Sealed(ordinal),
                4 => Made::Fetched(ordinal),
                5 => Made::GeneratedSigningKey(ordinal),
                6 => Made::Prompted(ordinal),
                7 => Made::Agreed(ordinal),
                // Whether the program held a derived or unwrapped secret's
                // bytes follows its parent's, which the designation omits.
                2 | 3 => return Err(Unpacked::Unsupported(DERIVED)),
                _ => return Err(Unpacked::Layout),
            };
            let policy = std::str::from_utf8(c.bytes()?)
                .ok()
                .and_then(SecretPolicy::parse)
                .ok_or(Unpacked::Layout)?;
            let grants = grants.ok_or(Unpacked::Unsupported(NO_FILES))?;
            Ok(grants
                .secrets()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .arrived(Origin { made, stream }, policy))
        }
        (CAPABILITY, 1) => capability(live, at, c),
        (MEDIA, 1) => media(live, at.stream, grants, c),
        (CLIENT, 1) => client(live, c),
        (SHARED, 1) => shared(live, at, c),
        (SOCKET, 1) => socket(live, c),
        _ => Err(Unpacked::Layout),
    }
}

/// A capability from its snapshot after the tag (recording.md, "Snapshots"):
/// tag 5, its ordinal where it arrives, its kind and stored bytes. It is
/// granted on the receiving unit's cell, which keeps its grant so a value
/// that carries it on snapshots it again.
fn capability(
    live: &mut Live,
    at: Receiver<'_>,
    c: &mut format::Cursor<'_>,
) -> Result<u64, Unpacked> {
    match c.u8()? {
        5 => {}
        6 => return Err(Unpacked::Unsupported(VIRTUAL)),
        format::HOMED_CAPABILITY => return virtual_clock(live, at, c),
        format::SERVED_DIR_CAPABILITY => return served_dir(live, at, c),
        _ => return Err(Unpacked::Layout),
    }
    let ordinal = c.varint()?;
    let kind = c.u8()?;
    // Env, Exec and Cred replay against the grants the root's startup
    // installs by its own ordinals, which an arriving grant's lacks.
    if matches!(kind, 7 | 13 | 14) {
        return Err(Unpacked::Unsupported(RULED_GRANT));
    }
    let stored = c.bytes()?.to_vec();
    let registry = at.registry.ok_or(Unpacked::Unsupported(NO_FILES))?;
    if ordinal != live.unit_object() {
        return Err(Unpacked::Layout);
    }
    // A Net's snapshot holds its rules: the run pins them, and its
    // operations here read them by this ordinal.
    if kind == hirsel_rt_host::entry::NET {
        let rules = hirsel_rt_host::net::RulesStorage::new(format::read_net_snapshot(&stored)?);
        live.replay_net_rules
            .insert(ordinal as usize, rules.handle());
        registry
            .run_grants()
            .unit_net_rules
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(rules);
    }
    // A read-only Dir keeps its restriction where it arrives: its word
    // carries the right a write refuses at, and its grant is the read-only
    // Dir grant the recorder kept, so a value that carries it on snapshots
    // it again with kind 17.
    let read_only = kind == format::READ_ONLY_DIR_KIND;
    let grant = if read_only {
        if !stored.is_empty() {
            return Err(Unpacked::Layout);
        }
        super::super::item_grants::CrossGrant::granted(format::DIR_KIND, vec![1])
    } else {
        super::super::item_grants::CrossGrant::granted(kind, stored)
    };
    live.grants.insert(ordinal as usize, grant);
    let word = registry.grant(at.provider, handle(at.generation, ordinal as usize));
    Ok(if read_only {
        word | hirsel_core_ids::host_op::DIR_READ_ONLY
    } else {
        word
    })
}

fn served_dir(live: &mut Live, at: Receiver<'_>, c: &mut Cursor<'_>) -> Result<u64, Unpacked> {
    let ordinal = c.varint()?;
    let grant = format::ServedDirGrant::read(c)?;
    let dir = grant.dir;
    let word = if let Some(binding) = live.takes.dir_bindings.get_mut(&dir) {
        if ordinal != binding.ordinal as u64 {
            return Err(Unpacked::Layout);
        }
        match binding.word {
            Some(word) => word,
            None => {
                let registry = at.registry.ok_or(Unpacked::Unsupported(NO_FILES))?;
                let word = registry.grant(at.provider, handle(at.generation, binding.ordinal));
                binding.word = Some(word);
                word
            }
        }
    } else {
        // A Dir's home binds it before any other Unit can hold it, so an
        // unbound one never arrives there.
        if dir.home() == at.stream || ordinal != live.objects.len() as u64 + 1 {
            return Err(Unpacked::Layout);
        }
        let registry = at.registry.ok_or(Unpacked::Unsupported(NO_FILES))?;
        let ordinal = live.unit_object() as usize;
        let word = registry.grant(at.provider, handle(at.generation, ordinal));
        dir_grants::mounts::bind(
            live,
            dir,
            dir_grants::mounts::DirBinding {
                ordinal,
                word: Some(word),
            },
            None,
        );
        word
    };
    Ok(word | if grant.read_only { DIR_READ_ONLY } else { 0 })
}

fn virtual_clock(
    live: &mut Live,
    at: Receiver<'_>,
    c: &mut format::Cursor<'_>,
) -> Result<u64, Unpacked> {
    let ordinal = c.varint()?;
    let home = format::ClockHome::read(c)?;
    if let Some(binding) = live.takes.virtual_clocks.get(&home) {
        return (ordinal == binding.ordinal as u64)
            .then_some(binding.word)
            .ok_or(Unpacked::Layout);
    }
    // A home Unit can only receive back a Clock it has already created. Other
    // Units may replay alone, with no tape for the clock's home.
    if home.stream == at.stream || ordinal != live.objects.len() as u64 + 1 {
        return Err(Unpacked::Layout);
    }
    let registry = at.registry.ok_or(Unpacked::Unsupported(NO_FILES))?;
    let ordinal = live.unit_object() as usize;
    let word = registry.grant(at.provider, handle(at.generation, ordinal));
    clock_grants::bind(live, home, clock_grants::Binding { ordinal, word }, None);
    Ok(word)
}

/// Whether this replay reads a tape of another revision (`--diagnose`).
static ACROSS: AtomicBool = AtomicBool::new(false);

/// The replay reads a tape whose revision is not the replaying build's.
pub(in crate::tape) fn set_across(differs: bool) {
    ACROSS.store(differs, Relaxed);
}

/// A client from its snapshot after the tag (recording.md, "Snapshots"): a
/// stand-in with the item layout of the connection it names, numbered where
/// it arrives. A tape of another revision is refused: its recorded layout
/// need not be the replaying send site's.
fn client(live: &mut Live, c: &mut format::Cursor<'_>) -> Result<u64, Unpacked> {
    if c.u8()? != 0 {
        return Err(Unpacked::Layout);
    }
    if ACROSS.load(Relaxed) {
        return Err(Unpacked::Unsupported(ACROSS_CLIENT));
    }
    let ordinal = c.varint()?;
    let stream = c.u32()?;
    let of = c.varint()?;
    let [cap, room, logical, bytes] = [c.u64()?, c.u64()?, c.u64()?, c.u64()?];
    let rows = c.varint()?;
    let mut owners = Vec::new();
    for _ in 0..rows {
        owners.push([c.varint()?, c.varint()?, c.varint()?, c.varint()?]);
    }
    if ordinal != live.unit_object() {
        return Err(Unpacked::Layout);
    }
    let (conn, word) =
        hirsel_rt_kernel::units_lang::replay::stand_in(cap, logical, room, bytes, &owners)
            .ok_or(Unpacked::Layout)?;
    let of = super::super::StandIn {
        stream,
        ordinal: of,
        cap,
        room,
        logical,
        bytes,
        owners,
    };
    super::super::stand_in(live, conn, word as usize, ordinal, of);
    Ok(word)
}

/// A keyless media slot, using its birth and its ordinal in the receiving
/// stream. A share born in the receiving stream holds that unit's charge again.
fn media(
    live: &mut Live,
    receiving: u32,
    grants: Option<&RunGrants>,
    c: &mut format::Cursor<'_>,
) -> Result<u64, Unpacked> {
    let tag = c.u8()?;
    let ordinal = c.varint()?;
    if ordinal != live.unit_object() {
        return Err(Unpacked::Layout);
    }
    let stream = c.u32()?;
    let delivery = c.varint()?;
    let admission = if delivery == 0 { c.varint()? } else { 0 };
    let grants = grants.ok_or(Unpacked::Unsupported(NO_FILES))?;
    let origin = hirsel_rt_host::media::Origin::arrived((stream, delivery, admission), ordinal);
    let group = match tag {
        8 => Group::from_case(c.u8()?.into()).ok_or(Unpacked::Layout)?,
        9..=12 => return Ok(hirsel_rt_host::media::restore(tag, origin, c)?),
        _ => return Err(Unpacked::Layout),
    };
    let ticket = hirsel_rt_host::media::run_state(grants)
        .agreements
        .arrived_share();
    let charge = (stream == receiving)
        .then(|| hirsel_rt_host::media::returned(grants, (stream, delivery, admission)))
        .flatten();
    Ok(hirsel_rt_host::media::hold(
        hirsel_rt_host::secret::key_share::Share {
            key: None,
            ticket: hirsel_rt_host::secret::key_share::RegistryTicket::new(ticket),
            origin: (2, ordinal),
            charge,
            tape: origin,
            group,
        },
    ))
}

/// A `Shared` holder from its snapshot after the tag (recording.md, "Snapshots"):
/// tag 1, its arriving ordinal, home stream and home ordinal, then the payload
/// value. Allocates an uncharged replay stand-in node registered under its home.
fn shared(live: &mut Live, at: Receiver<'_>, c: &mut format::Cursor<'_>) -> Result<u64, Unpacked> {
    if c.u8()? != 1 {
        return Err(Unpacked::Layout);
    }
    let ordinal = c.varint()?;
    let home_stream = c.u32()?;
    let home_ordinal = c.varint()?;
    if ordinal != live.unit_object() {
        return Err(Unpacked::Layout);
    }
    let plain = c.bytes()?;
    let parts = c.varint()?;
    let (flat, bytes, owners) = if parts == 0 {
        (plain.to_vec(), plain.len(), Vec::new())
    } else {
        let (bytes, owners) = super::super::find_node_layout(home_stream, home_ordinal)
            .ok_or(Unpacked::Unsupported(FOREIGN_SHARED))?;
        let bytes = bytes as usize;
        let flat = super::packed_body(
            plain,
            parts,
            c,
            vec![0; bytes],
            (0, bytes),
            &owners,
            &mut |kind, c| word(live, at, kind, c),
        )?;
        (flat, bytes, owners)
    };
    // SAFETY: `flat` holds `bytes` flat bytes plus live `SEQ` element bytes laid out by `owners`.
    let node = unsafe { hirsel_rt_kernel::shared::replay_stand_in(&flat, bytes, &owners) } as usize;
    super::super::shared_stand_in(
        live,
        node,
        ordinal,
        home_stream,
        home_ordinal,
        bytes as u64,
        owners,
    );
    Ok(node as u64)
}

/// A TCP `Socket` (tag 2) or `Listener` (tag 3) from its snapshot after the
/// tag (recording.md, "Snapshots").
fn socket(live: &mut Live, c: &mut format::Cursor<'_>) -> Result<u64, Unpacked> {
    let tag = c.u8()?;
    if tag == 4 {
        return Err(Unpacked::Unsupported(UDP_SOCKET));
    }
    if !matches!(tag, 2 | 3) {
        return Err(Unpacked::Layout);
    }
    let ordinal = c.varint()?;
    let snapshot = super::super::crossing::parse_snapshot(tag, c)?;
    if ordinal != live.unit_object() {
        return Err(Unpacked::Layout);
    }
    live.sockets.insert(ordinal as usize, snapshot);
    let key = ordinal << 2;
    live.takes
        .arrived_sockets
        .push((key, super::super::crossing::snapshot_origin(snapshot)));
    Ok(key)
}

const DERIVED: &str = "a value holding a Secret derived or unwrapped in another unit";
const NO_FILES: &str =
    "a value holding a capability, a Secret or a media handle in a unit without host files";
const VIRTUAL: &str = "a value holding a capability of virtual construction";
const RULED_GRANT: &str = "a value holding an Env, Exec or Cred capability";
const FOREIGN_SHARED: &str = "a foreign Shared holder whose payload holds owners";
const UDP_SOCKET: &str = "a value holding a UdpSocket";
const ACROSS_CLIENT: &str = "a client arriving in a replay of another revision";
