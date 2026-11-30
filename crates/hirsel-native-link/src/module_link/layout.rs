use super::*;
use std::ops::Range;

/// Pristine text and data before relocations. Keeping the prior input owners
/// makes their addresses unambiguous for the lifetime of the range directory.
#[derive(Default)]
pub struct Layout {
    members: Vec<Arc<LinkMember>>,
    ranges: BTreeMap<(usize, usize), (Band, Range<usize>)>,
    linked: Option<Linked>,
    text: Vec<u8>,
    data: Vec<u8>,
}

impl Layout {
    pub(super) fn new(
        members: &[Arc<LinkMember>],
        ranges: BTreeMap<(usize, usize), (Band, Range<usize>)>,
        text: &[u8],
        data: &[u8],
    ) -> Self {
        Self {
            members: members.to_vec(),
            ranges,
            linked: None,
            text: text.to_owned(),
            data: data.to_owned(),
        }
    }
}

struct Linked {
    roots: Vec<RootSpec>,
    image: Image,
    at: Placement,
    references: Vec<Reference>,
    applied: BTreeMap<Part, Applied>,
}

#[derive(PartialEq)]
struct RootSpec {
    role: hirsel_mod::EntryRole,
    identity: Option<ContentHash>,
    symbol: String,
    descriptor: Option<String>,
    signature: ContentHash,
    waits: bool,
}

impl From<&Root<'_>> for RootSpec {
    fn from(root: &Root<'_>) -> Self {
        Self {
            role: root.role,
            identity: root.identity,
            symbol: root.symbol.to_owned(),
            descriptor: root.descriptor.map(str::to_owned),
            signature: root.signature,
            waits: root.waits,
        }
    }
}

impl Layout {
    pub(super) fn remember(
        &mut self,
        roots: &[Root<'_>],
        image: &Image,
        at: Placement,
        references: Vec<Reference>,
        applied: BTreeMap<Part, Applied>,
    ) {
        self.linked = Some(Linked {
            roots: roots.iter().map(RootSpec::from).collect(),
            image: image.clone(),
            at,
            references,
            applied,
        });
    }

    /// An equal-sized edit with the same symbols and relocations leaves every
    /// address, displacement and descriptor in place. Compare the complete
    /// symbol and relocation inputs of each replacement before copying its
    /// bytes into a clone of the relocated image. A replaced section with
    /// relocations takes them again at the retained placement, and its
    /// fixups replace the ones it had. Roots and binding tables come from the
    /// new verified publication.
    pub(super) fn edit(
        &self,
        header: Header,
        members: &[Arc<LinkMember>],
        roots: &[Root<'_>],
    ) -> Option<Image> {
        let linked = self.linked.as_ref()?;
        if linked.image.header.target != header.target
            || roots.len() != linked.roots.len()
            || roots
                .iter()
                .zip(&linked.roots)
                .any(|(root, prior)| RootSpec::from(root) != *prior)
            || members.len() != self.members.len()
        {
            return None;
        }
        let mut patches = Vec::new();
        for (object, (prior, next)) in self.members.iter().zip(members).enumerate() {
            if Arc::ptr_eq(prior, next) {
                continue;
            }
            if prior.format != next.format
                || prior.arch != next.arch
                || prior.symbols != next.symbols
                || prior.sections.len() != next.sections.len()
            {
                return None;
            }
            for (&index, old) in &prior.sections {
                let section = next.sections.get(&index)?;
                if section.name != old.name
                    || section.kind != old.kind
                    || section.address != old.address
                    || section.size != old.size
                    || section.align != old.align
                    || section.functions != old.functions
                    || section.relocations != old.relocations
                {
                    return None;
                }
                let key = (Arc::as_ptr(prior) as usize, index);
                let Some((band, range)) = self.ranges.get(&key) else {
                    continue;
                };
                let raw = section.bytes().ok()?;
                let original = match band {
                    Band::Text => &self.text[range.clone()],
                    Band::Data => &self.data[range.clone()],
                };
                if raw == original {
                    continue;
                }
                // A changed zero-filled section takes the full linker.
                if raw.len() != range.len() {
                    return None;
                }
                let relocated = if section.relocations.is_empty() {
                    None
                } else {
                    match next.format {
                        ObjectFormat::Elf => Some(linked.applied.get(&(object, index))?),
                        // A Mach-O relocation reads its addend from the bytes it
                        // relocates, so the retained references name the old ones.
                        ObjectFormat::MachO => return None,
                    }
                };
                patches.push((*band, range.clone(), raw, relocated));
            }
        }
        let mut image = linked.image.clone();
        image.header = Header {
            text_align: image.header.text_align,
            data_align: image.header.data_align,
            ..header
        };
        let slots = 8 * linked.at.rows.len() as u64;
        let mut text_align = u64::from(image.header.text_align);
        for (band, range, raw, relocated) in patches {
            let bytes = match band {
                Band::Text => &mut image.text,
                Band::Data => &mut image.data,
            };
            bytes[range].copy_from_slice(raw);
            let Some(applied) = relocated else {
                continue;
            };
            let (mut text_fixups, mut data_fixups) = (Vec::new(), Vec::new());
            for reference in &linked.references[applied.references.clone()] {
                let mut out = Bands {
                    text: &mut image.text,
                    data: &mut image.data,
                    text_fixups: &mut text_fixups,
                    data_fixups: &mut data_fixups,
                    text_align: &mut text_align,
                };
                linked
                    .at
                    .apply(header.target.arch(), members, slots, reference, &mut out)
                    .ok()?;
            }
            if text_fixups.len() != applied.text_fixups.len()
                || data_fixups.len() != applied.data_fixups.len()
            {
                return None;
            }
            image.text_fixups[applied.text_fixups.clone()].copy_from_slice(&text_fixups);
            image.data_fixups[applied.data_fixups.clone()].copy_from_slice(&data_fixups);
        }
        if text_align != u64::from(image.header.text_align) {
            return None;
        }
        Some(image)
    }
}

pub(super) fn append(
    previous: Option<&Layout>,
    next: Option<&mut BTreeMap<(usize, usize), (Band, Range<usize>)>>,
    destination: &mut Vec<u8>,
    band: Band,
    member: &Arc<LinkMember>,
    index: usize,
    section: &Section,
) -> Result<(), String> {
    let key = (Arc::as_ptr(member) as usize, index);
    let start = destination.len();
    if let Some(previous) = previous
        && let Some((band, range)) = previous.ranges.get(&key)
    {
        let source = match band {
            Band::Text => &previous.text,
            Band::Data => &previous.data,
        };
        destination.extend_from_slice(&source[range.clone()]);
    } else {
        let bytes = section.bytes()?;
        if band == Band::Data && bytes.is_empty() {
            destination.resize(start + section.size as usize, 0);
        } else {
            destination.extend_from_slice(bytes);
        }
    }
    if let Some(next) = next {
        next.insert(key, (band, start..destination.len()));
    }
    Ok(())
}
