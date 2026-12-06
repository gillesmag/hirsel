//! Laws of block admission: a module is assembled from a verified base plus the
//! blocks it does not hold, and no byte the assembly did not check is returned.
use super::image;
use crate::{BLOCK, Density, Image, Refused, Source, Verified, assemble, named};
use std::cell::Cell;
use std::io;

/// Bytes that count what is read from them.
struct Counted<'a> {
    bytes: &'a [u8],
    read: Cell<u64>,
}

impl Source for Counted<'_> {
    fn len(&self) -> io::Result<u64> {
        Source::len(self.bytes)
    }
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        self.read.set(self.read.get() + buf.len() as u64);
        self.bytes.read_at(buf, offset)
    }
}

/// `image()` at edit density with `blocks` 64 KiB blocks of text in one span.
fn sized(blocks: usize) -> Image {
    let mut image = image();
    image.header.density = Density::Edit;
    image.text = vec![0x90; blocks * BLOCK];
    image.spans[0].length = image.text.len() as u32;
    image
}

fn verified(bytes: &[u8]) -> Verified {
    let (_, digest) = named(bytes).unwrap();
    let cold = assemble(bytes, digest, None).unwrap();
    assert_eq!(cold.reused, 0);
    cold.module
}

/// The edit every case makes: one text byte in block 2.
fn edited(blocks: usize) -> Vec<u8> {
    let mut image = sized(blocks);
    image.text[2 * BLOCK + 5] = 0xcc;
    image.encode()
}

/// An edit that changes one block reads the head, the table and that block,
/// whatever the module's size: a module with twice the text reads the same bytes
/// past its longer table (32 bytes a block). Hand-derived from the format: the
/// geometry has the same words at both sizes but one partition triple per text
/// block, and only text block 2 changes.
#[test]
fn an_edit_reads_the_blocks_it_changed_and_not_the_module() {
    let mut past_table = Vec::new();
    for blocks in [8, 16] {
        let before = sized(blocks).encode();
        let after = edited(blocks);
        let (_, digest) = named(&after[..]).unwrap();
        let source = Counted {
            bytes: &after,
            read: Cell::new(0),
        };
        let assembly = assemble(&source, digest, Some(verified(&before))).unwrap();
        assert_eq!(assembly.module.bytes(), &after[..]);
        assert_eq!(assembly.module.digest(), crate::digest(&after));
        assert_eq!(assembly.read, 1);
        let module = crate::Module::parse(&after).unwrap();
        let file = module.geometry().file();
        assert_eq!(assembly.reused, file.blocks - 1);
        let front_and_table = (file.front + 32 * file.blocks) as u64;
        assert_eq!(source.read.get(), front_and_table + BLOCK as u64);
        past_table.push(source.read.get() - 32 * file.blocks as u64 - file.front as u64);
    }
    assert_eq!(past_table[0], past_table[1]);
}

/// A changed block whose bytes disagree with its new entry is refused, with a
/// base or without one.
#[test]
fn a_tampered_changed_block_is_refused() {
    let before = sized(8).encode();
    let after = edited(8);
    let (_, digest) = named(&after[..]).unwrap();
    let text = crate::Module::parse(&after)
        .unwrap()
        .geometry()
        .file()
        .sections[0]
        .0;
    let mut tampered = after.clone();
    tampered[text + 2 * BLOCK + 6] ^= 1;
    for base in [Some(verified(&before)), None] {
        assert_eq!(
            assemble(&tampered[..], digest, base).err(),
            Some(Refused::Digest)
        );
    }
}

/// A block on disk that disagrees with its entry, where the entry equals the
/// base's, is never read: the assembly holds the base's verified bytes, which are
/// the clean module's. With no base the same file is refused.
#[test]
fn a_tampered_unchanged_block_serves_the_verified_bytes_or_is_refused() {
    let before = sized(8).encode();
    let after = edited(8);
    let (_, digest) = named(&after[..]).unwrap();
    let text = crate::Module::parse(&after)
        .unwrap()
        .geometry()
        .file()
        .sections[0]
        .0;
    let mut tampered = after.clone();
    tampered[text + 3] = 0xcc;
    let assembly = assemble(&tampered[..], digest, Some(verified(&before))).unwrap();
    assert_eq!(assembly.module.bytes(), &after[..]);
    assert_eq!(
        assemble(&tampered[..], digest, None).err(),
        Some(Refused::Digest)
    );
}

/// The head and table must compose to the digest asked for before any block
/// is read.
#[test]
fn another_digest_reads_no_block() {
    let after = edited(8);
    let (_, mut digest) = named(&after[..]).unwrap();
    digest.0[0] ^= 1;
    let source = Counted {
        bytes: &after,
        read: Cell::new(0),
    };
    let base = verified(&sized(8).encode());
    assert_eq!(
        assemble(&source, digest, Some(base)).err(),
        Some(Refused::Digest)
    );
    let file = crate::Module::parse(&after).unwrap().geometry().file();
    assert_eq!(source.read.get(), (file.front + 32 * file.blocks) as u64);
}
