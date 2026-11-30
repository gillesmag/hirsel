use super::*;
use std::ops::Range;

/// Pristine text and data before relocations. Keeping the prior input owners
/// makes their addresses unambiguous for the lifetime of the range directory.
#[derive(Default)]
pub struct Layout {
    _members: Vec<Arc<LinkMember>>,
    ranges: BTreeMap<(usize, usize), (Band, Range<usize>)>,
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
            _members: members.to_vec(),
            ranges,
            text: text.to_owned(),
            data: data.to_owned(),
        }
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
