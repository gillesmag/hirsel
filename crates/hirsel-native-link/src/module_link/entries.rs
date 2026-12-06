//! The entries a link adds after placement: local callables and an activation's
//! binding table.
use super::*;

pub(super) fn finish_bindings<Text>(
    image: &mut Image<Text>,
    activation: bool,
    binding: Option<Binding>,
) -> Result<(), String> {
    if activation {
        let tail = image.data.len();
        let binding = binding.ok_or("an activation has no binding table")?;
        if let Some(descriptor) = binding.class_install.as_ref() {
            append_private_descriptor(image, hirsel_mod::EntryRole::ClassInstall, descriptor)?;
        }
        if let Some(descriptor) = binding.prepare.as_ref() {
            append_private_descriptor(image, hirsel_mod::EntryRole::Prepare, descriptor)?;
        }
        // An adapter the Place's code never names has no descriptor and no row.
        let texts: FxHashMap<ContentHash, u32> = image
            .entries
            .iter()
            .filter(|entry| entry.role == hirsel_mod::EntryRole::LocalCallable)
            .map(|entry| (entry.identity, entry.text))
            .collect();
        let mut rows: Vec<_> = binding
            .candidates
            .into_iter()
            .filter_map(|mut row| {
                row.adapter = *texts.get(&row.identity)?;
                Some(row)
            })
            .collect();
        let accessor = |at: usize| {
            binding.accessors[at]
                .and_then(|identity| texts.get(&identity).copied())
                .ok_or("the binding table lacks an accessor")
        };
        let handoff = if hirsel_mod::has_bindings_getter(image.imports.iter().copied()) {
            let (identity, input, output) =
                binding.handoff.ok_or("serving factory lacks its handoff")?;
            if Some(input) != binding.table_type {
                return Err("serving factory requires another registration type".into());
            }
            let entry = image
                .entries
                .iter()
                .find(|entry| {
                    entry.role == hirsel_mod::EntryRole::LocalCallable && entry.identity == identity
                })
                .ok_or("serving handoff is missing its descriptor")?;
            Some(hirsel_mod::Handoff {
                descriptor: entry.descriptor,
                output,
            })
        } else {
            None
        };
        let table = hirsel_mod::BindingTable {
            schema: binding.schema,
            handoff,
            fact: accessor(0)?,
            key: accessor(1)?,
            release: accessor(2)?,
            size: binding.table.0,
            align: binding.table.1,
        };
        let table_at = image.data.len();
        image.append_bindings(&mut rows, table)?;
        // At edit density the tail past the cells takes a power of two, the
        // descriptors at its start and the binding table at its end, so a binding
        // table that grows a little moves neither the band's end nor a cell.
        if image.header.density == hirsel_mod::Density::Edit {
            let len = image.data.len() - tail;
            let gap = len.next_power_of_two() - len;
            image
                .data
                .splice(table_at..table_at, std::iter::repeat_n(0, gap));
        }
    }
    Ok(())
}

/// The private entry has the checked Serve identity, a revision carrier and a
/// code distance to the Install wrapper. No ordinary callable names this row.
fn append_private_descriptor<Text>(
    image: &mut Image<Text>,
    role: hirsel_mod::EntryRole,
    pin: &hirsel_mod::PinnedDescriptor,
) -> Result<(), String> {
    let entry = image
        .entries
        .iter_mut()
        .find(|entry| entry.role == role)
        .ok_or("missing private root")?;
    image.data.resize(image.data.len().next_multiple_of(8), 0);
    let at = image.data.len();
    let offset = offset32((at + hirsel_mod::SLOTS) as u64, "class Install descriptor")?;
    let revision = (hirsel_mod::DESCRIPTOR + pin.identity.len()).next_multiple_of(8);
    image.data.extend_from_slice(&0u64.to_le_bytes());
    image
        .data
        .extend_from_slice(&(pin.identity.len() as u64).to_le_bytes());
    image
        .data
        .extend_from_slice(&(revision as u64).to_le_bytes());
    image.data.extend_from_slice(&pin.identity);
    image.data.resize(at + revision, 0);
    image.data.extend_from_slice(&32u64.to_le_bytes());
    image.data.extend_from_slice(&pin.revision.0);
    image.data_fixups.push(Fixup {
        site: offset,
        kind: Kind::Rel64Text,
        bias: 0,
        addend: i64::from(entry.text),
    });
    entry.descriptor = offset;
    Ok(())
}

pub(super) fn local_callables(link: &ResolvedLink<'_>, image: &mut Image) -> Result<(), String> {
    let named: FxHashSet<u32> = image.entries.iter().map(|row| row.descriptor).collect();
    let text_targets: FxHashMap<u32, i64> = image
        .data_fixups
        .iter()
        .filter(|fixup| fixup.kind == Kind::Rel64Text)
        .map(|fixup| (fixup.site, fixup.addend))
        .collect();
    let suffix = hirsel_core_ir::PACK_CALLABLE_SUFFIX.as_bytes();
    let mut callables: Vec<(&[u8], usize, SymbolIndex)> = link
        .globals
        .iter()
        .filter_map(|(name, &(object, symbol, _))| {
            let adapter = name.bytes.strip_suffix(suffix)?;
            Some((adapter, object, symbol))
        })
        .collect();
    callables.sort_unstable_by_key(|&(adapter, _, _)| adapter);
    for (adapter, object, symbol) in callables {
        let Target::Place(part, offset) = link.resolve(object, symbol, 0)? else {
            continue;
        };
        let Some(start) = link.at.start_of(part) else {
            continue;
        };
        let descriptor = offset32(start + offset, "local callable descriptor")?;
        if named.contains(&descriptor) {
            continue;
        }
        let text = text_targets
            .get(&descriptor)
            .and_then(|&n| u32::try_from(n).ok())
            .ok_or("local callable descriptor lacks a text fixup")?;
        let identity = std::str::from_utf8(adapter)
            .ok()
            .and_then(identity)
            .ok_or("local callable has no adapter identity")?;
        image.entries.push(Entry {
            role: hirsel_mod::EntryRole::LocalCallable,
            identity,
            signature: ContentHash([0; 32]),
            text,
            descriptor,
            waits: false,
        });
    }
    Ok(())
}

/// The code identity a function symbol `h<64 hex digits>` spells.
pub(super) fn identity(symbol: &str) -> Option<ContentHash> {
    let hex = symbol.strip_prefix('h')?.as_bytes();
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0; 32];
    for (byte, pair) in out.iter_mut().zip(hex.chunks_exact(2)) {
        *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(ContentHash(out))
}
