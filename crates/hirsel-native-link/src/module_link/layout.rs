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
    /// Why the link that made this layout could not edit the one before it.
    pub(super) refused: Option<&'static str>,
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
            refused: None,
        }
    }

    /// Why the last link through this layout was a full link. `None` after
    /// an edit of the retained image.
    pub fn refusal(&self) -> Option<&'static str> {
        self.refused
    }
}

/// The global names of a link. A member may rename a symbol only when no
/// other member's resolution can read the old or the new name.
#[derive(Default)]
pub(super) struct Names {
    /// The definition every global name resolved to.
    pub(super) defined: BTreeMap<Box<[u8]>, (usize, usize)>,
    /// The names a member leaves undefined or more than one member defines.
    pub(super) shared: BTreeSet<Box<[u8]>>,
}

struct Linked {
    roots: Vec<RootSpec>,
    image: Image,
    at: Placement,
    references: Vec<Reference>,
    applied: BTreeMap<Part, Applied>,
    names: Names,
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
        names: Names,
    ) {
        self.linked = Some(Linked {
            roots: roots.iter().map(RootSpec::from).collect(),
            image: image.clone(),
            at,
            references,
            applied,
            names,
        });
    }

    /// An equal-sized edit with the same symbols and relocations leaves every
    /// address, displacement and descriptor in place. Compare the complete
    /// symbol and relocation inputs of each replacement before copying its
    /// bytes into a clone of the relocated image. A replaced section with
    /// relocations takes them again at the retained placement, and its
    /// fixups replace the ones it had. Roots and binding tables come from the
    /// new verified publication.
    ///
    /// A replacement may rename a symbol it defines (an emitter names an
    /// object's statics and code sections by the object's key). A local name
    /// reaches no resolution. A global one is taken only when it resolved to
    /// this member alone and no member, root or callable row reads the old or
    /// the new name, so the full link would resolve every reference as before.
    pub(super) fn edit(
        &self,
        header: Header,
        members: &[Arc<LinkMember>],
        roots: &[Root<'_>],
    ) -> Result<Image, &'static str> {
        let linked = self.linked.as_ref().ok_or("no retained link")?;
        if linked.image.header.target != header.target
            || roots.len() != linked.roots.len()
            || roots
                .iter()
                .zip(&linked.roots)
                .any(|(root, prior)| RootSpec::from(root) != *prior)
        {
            return Err("the target or the roots changed");
        }
        if members.len() != self.members.len() {
            return Err("the member count changed");
        }
        let suffix = hirsel_core_ir::PACK_CALLABLE_SUFFIX.as_bytes();
        let rooted = |name: &[u8]| {
            roots.iter().any(|root| {
                root.symbol.as_bytes() == name
                    || match root.descriptor {
                        Some(descriptor) => descriptor.as_bytes() == name,
                        None => name
                            .strip_suffix(b"$static")
                            .is_some_and(|symbol| symbol == root.symbol.as_bytes()),
                    }
            })
        };
        let read = |name: &[u8]| {
            linked.names.shared.contains(name) || name.ends_with(suffix) || rooted(name)
        };
        let mut renamed = BTreeSet::new();
        let mut patches = Vec::new();
        for (object, (prior, next)) in self.members.iter().zip(members).enumerate() {
            if Arc::ptr_eq(prior, next) {
                continue;
            }
            if prior.format != next.format
                || prior.arch != next.arch
                || prior.symbols().len() != next.symbols().len()
                || prior.sections().len() != next.sections().len()
            {
                return Err("a member's format, symbol count or section count changed");
            }
            for (old, new) in prior.symbols().iter().zip(next.symbols()) {
                let index = old.index as usize;
                let at = new.index as usize;
                if index != at
                    || old.global() != new.global()
                    || old.weak() != new.weak()
                    || old.undefined() != new.undefined()
                    || old.home() != new.home()
                    || old.address != new.address
                {
                    return Err("a member's symbol changed");
                }
                let old_name = prior.symbol_name(old);
                let new_name = next.symbol_name(new);
                if old_name == new_name {
                    continue;
                }
                // A sized function's name is its span's name in the image.
                if old.undefined()
                    || prior.sections().iter().any(|(_, section)| {
                        section
                            .functions
                            .iter()
                            .any(|f| f.size != 0 && f.name.0 == index)
                    })
                {
                    return Err("a member renamed a reference or a function");
                }
                if old.global()
                    && (linked.names.defined.get(old_name) != Some(&(object, index))
                        || linked.names.defined.contains_key(new_name)
                        || read(old_name)
                        || read(new_name)
                        || !renamed.insert(new_name))
                {
                    return Err("a member renamed a global another resolution reads");
                }
            }
            for &(index_u32, ref old) in prior.sections() {
                let index = index_u32 as usize;
                let section = next
                    .section(index)
                    .map_err(|_| "a member's section moved")?;
                if section.name != old.name
                    || section.kind != old.kind
                    || section.address != old.address
                    || section.size != old.size
                    || section.align != old.align
                    || section.functions != old.functions
                    || section.relocations != old.relocations
                {
                    return Err("a member's section shape or relocations changed");
                }
                let key = (Arc::as_ptr(prior) as usize, index);
                let Some((band, range)) = self.ranges.get(&key) else {
                    continue;
                };
                let raw = section
                    .bytes()
                    .map_err(|_| "a member's section has no bytes")?;
                let original = match band {
                    Band::Text => &self.text[range.clone()],
                    Band::Data => &self.data[range.clone()],
                };
                if raw == original {
                    continue;
                }
                // A changed zero-filled section takes the full linker.
                if raw.len() != range.len() {
                    return Err("a zero-filled section changed");
                }
                let relocated = if section.relocations.is_empty() {
                    None
                } else {
                    match next.format {
                        ObjectFormat::Elf => Some(
                            linked
                                .applied
                                .get(&(object, index))
                                .ok_or("a changed section has no retained references")?,
                        ),
                        // A Mach-O relocation reads its addend from the bytes it
                        // relocates, so the retained references name the old ones.
                        ObjectFormat::MachO => {
                            return Err("a Mach-O relocated section changed");
                        }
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
            let (mut text_fixups, mut data_fixups, mut words) =
                (Vec::new(), Vec::new(), Vec::new());
            for reference in &linked.references[applied.references.clone()] {
                let mut out = Bands {
                    text: &mut image.text,
                    data: &mut image.data,
                    text_fixups: &mut text_fixups,
                    data_fixups: &mut data_fixups,
                    words: &mut words,
                    text_align: &mut text_align,
                    cold_rip_fields: None,
                };
                linked
                    .at
                    .apply(header.target.arch(), members, slots, reference, &mut out)
                    .map_err(|_| "a retained reference no longer applies")?;
            }
            if text_fixups.len() != applied.text_fixups.len()
                || data_fixups.len() != applied.data_fixups.len()
            {
                return Err("a changed section's fixup count changed");
            }
            image.text_fixups[applied.text_fixups.clone()].copy_from_slice(&text_fixups);
            image.data_fixups[applied.data_fixups.clone()].copy_from_slice(&data_fixups);
        }
        if text_align != u64::from(image.header.text_align) {
            return Err("the text alignment changed");
        }
        Ok(image)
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
