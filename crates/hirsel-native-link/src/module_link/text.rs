use super::{Arch, Band, KeptSectionSpec};

#[derive(Debug)]
pub(super) struct TextBuffer {
    arch: Arch,
    pub(super) len: usize,
    pub(super) bytes: Vec<u8>,
    extents: Vec<(usize, usize, usize)>,
}

impl TextBuffer {
    pub(super) fn new(
        arch: Arch,
        len: usize,
        sections: &[KeptSectionSpec],
        stub_len: usize,
        retained: bool,
    ) -> Self {
        let mut extents = Vec::new();
        if retained {
            extents.extend(
                sections
                    .iter()
                    .filter(|s| s.band == Band::Text && s.len != 0)
                    .map(|s| (s.buf_start, 0, s.len)),
            );
            if stub_len != 0 {
                extents.push((0, 0, stub_len));
            }
            extents.sort_unstable_by_key(|extent| extent.0);
        } else {
            extents.push((0, 0, len));
        }
        let mut size = 0;
        for (_, packed, length) in &mut extents {
            *packed = size;
            size += *length;
        }
        let mut bytes = vec![0; size];
        fill_traps(
            arch,
            len,
            0,
            &mut bytes[..if retained { stub_len } else { len }],
        );
        Self {
            arch,
            len,
            bytes,
            extents,
        }
    }

    pub(super) fn packed_start(&self, image_start: usize) -> usize {
        let index = self
            .extents
            .partition_point(|&(start, _, _)| start <= image_start);
        let (start, packed, len) = self.extents[index - 1];
        debug_assert!(image_start < start + len);
        packed + image_start - start
    }

    pub(super) fn copy_range(&self, start: usize, dst: &mut [u8]) {
        let end = start + dst.len();
        fill_traps(self.arch, self.len, start, dst);
        let first = self.extents.partition_point(|&(s, _, n)| s + n <= start);
        for &(s, packed, n) in &self.extents[first..] {
            if s >= end {
                break;
            }
            let lo = s.max(start);
            let hi = (s + n).min(end);
            dst[lo - start..hi - start]
                .copy_from_slice(&self.bytes[packed + lo - s..packed + hi - s]);
        }
    }
}

fn fill_traps(arch: Arch, len: usize, start: usize, dst: &mut [u8]) {
    match arch {
        Arch::X86_64 => dst.fill(0xcc),
        Arch::Aarch64 => {
            let brk = 0xd420_0000u32.to_le_bytes();
            let count = (len / 4 * 4).saturating_sub(start).min(dst.len());
            for (offset, byte) in (start..).zip(&mut dst[..count]) {
                *byte = brk[offset % 4];
            }
            dst[count..].fill(0);
        }
    }
}
