use super::image;
use crate::{BLOCK, Density, Dirty, Image, Module, WriteState};
use std::io::Cursor;

fn sized(text_blocks: usize) -> Image {
    let mut img = image();
    img.header.density = Density::Edit;
    img.text = vec![0x90; text_blocks * BLOCK];
    img.spans.clear();
    img.names.clear();
    for b in 0..text_blocks {
        img.spans.push(crate::Span {
            start: (b * BLOCK) as u32,
            length: 16,
        });
        img.names.push(format!("fn_{b}"));
    }
    img
}

#[test]
fn merkle_tree_incremental_update_matches_cold_root_and_scales_logarithmically() {
    for count in [0usize, 1, 2, 3, 4, 5, 7, 8, 9, 16, 17, 63, 64, 65] {
        let mut table = vec![0u8; 32 * count];
        for i in 0..count {
            table[32 * i..32 * i + 8].copy_from_slice(&(i as u64).to_le_bytes());
        }
        let mut tree = crate::merkle::MerkleTree::from_table(&table);
        assert_eq!(tree.root(), crate::merkle::merkle_root(&table), "{count}");
        if count == 0 {
            continue;
        }
        let depth = (count as u64).next_power_of_two().trailing_zeros() as usize;
        for target in [0, count / 2, count - 1] {
            table[32 * target] ^= 0xff;
            let (root, ops) = tree.update(&[target], &table);
            assert_eq!(root, crate::merkle::merkle_root(&table), "{count}:{target}");
            assert!(ops <= depth, "count={count} ops={ops} > depth={depth}");
        }
    }
}

#[test]
fn incremental_write_hashes_only_dirty_blocks_and_matches_cold_digest() {
    let base_img = sized(32);
    let mut file = Cursor::new(Vec::new());
    let mut state: Option<WriteState> = None;
    let first = base_img
        .clone()
        .write_and_digest_over(&mut file, &mut state, None)
        .unwrap();
    assert_eq!(first.hashed, first.blocks);
    assert_eq!(first.digest, crate::digest(file.get_ref()));

    let mut edited = base_img.clone();
    edited.text[5 * BLOCK + 17] = 0xcc;
    let dirty = Dirty {
        base_id: state.as_ref().unwrap().id(),
        text: vec![5 * BLOCK + 17..5 * BLOCK + 18],
        ..Default::default()
    };
    let second = edited
        .clone()
        .write_and_digest_over(&mut file, &mut state, Some(&dirty))
        .unwrap();
    let depth = (second.blocks as u64).next_power_of_two().trailing_zeros() as usize;
    assert_eq!(second.hashed, 1);
    assert_eq!(second.stored, 1);
    assert!(second.merkle_ops <= depth, "{}", second.merkle_ops);
    assert_eq!(file.get_ref().as_slice(), edited.encode().as_slice());
    assert_eq!(second.digest, crate::digest(file.get_ref()));
    assert_eq!(
        second.digest,
        crate::named(file.get_ref().as_slice()).unwrap().1
    );

    let revert = Dirty {
        base_id: state.as_ref().unwrap().id(),
        text: vec![5 * BLOCK + 17..5 * BLOCK + 18],
        ..Default::default()
    };
    let third = base_img
        .clone()
        .write_and_digest_over(&mut file, &mut state, Some(&revert))
        .unwrap();
    assert_eq!(third.hashed, 1);
    assert_eq!(third.stored, 1);
    assert_eq!(third.digest, first.digest);
    assert_eq!(
        file.get_ref().as_slice(),
        base_img.clone().encode().as_slice()
    );

    let mut fresh = Cursor::new(Vec::new());
    let mut edited2 = base_img.clone();
    edited2.text[11 * BLOCK + 3] = 0xc3;
    let dirty2 = Dirty {
        base_id: state.as_ref().unwrap().id(),
        text: vec![11 * BLOCK + 3..11 * BLOCK + 4],
        ..Default::default()
    };
    let fourth = edited2
        .clone()
        .write_and_digest_over(&mut fresh, &mut state, Some(&dirty2))
        .unwrap();
    assert_eq!(fourth.hashed, 1);
    assert_eq!(fourth.stored, fourth.blocks);
    assert!(fourth.merkle_ops <= depth);
    assert_eq!(fresh.get_ref().as_slice(), edited2.encode().as_slice());
    assert_eq!(fourth.digest, crate::digest(fresh.get_ref()));
}

#[test]
fn tampered_or_cut_short_file_falls_back_soundly() {
    let base_img = sized(16);
    let mut file = Cursor::new(Vec::new());
    let mut state: Option<WriteState> = None;
    base_img
        .clone()
        .write_and_digest_over(&mut file, &mut state, None)
        .unwrap();

    let front = Module::parse(file.get_ref())
        .unwrap()
        .geometry()
        .file()
        .front;
    file.get_mut()[front] ^= 0xff;

    let mut edited = base_img.clone();
    edited.text[3 * BLOCK] = 0xcc;
    let dirty = Dirty {
        base_id: state.as_ref().unwrap().id(),
        text: vec![3 * BLOCK..3 * BLOCK + 1],
        ..Default::default()
    };
    let written = edited
        .clone()
        .write_and_digest_over(&mut file, &mut state, Some(&dirty))
        .unwrap();
    let expected = edited.encode();
    assert_eq!(file.get_ref().as_slice(), expected.as_slice());
    assert_eq!(written.digest, crate::digest(&expected));

    let stale = Dirty {
        base_id: state.as_ref().unwrap().id() + 99,
        ..Default::default()
    };
    let cold = base_img
        .clone()
        .write_and_digest_over(&mut file, &mut state, Some(&stale))
        .unwrap();
    assert_eq!(cold.hashed, cold.blocks);
    assert_eq!(
        file.get_ref().as_slice(),
        base_img.clone().encode().as_slice()
    );
    assert_eq!(cold.digest, crate::digest(file.get_ref()));
}

#[test]
fn fixup_order_tracks_moved_sites_and_current_values_across_writes() {
    let mut img = sized(3);
    let mut file = Cursor::new(Vec::new());
    let mut state = None;
    let fixup = img.text_fixups[0];
    let last = (2 * BLOCK + 8) as u32;
    for sites in [
        vec![last, 24, 8],
        vec![last, 24, 8],
        vec![24, last, 8],
        vec![8, 24],
        vec![last, 8],
    ] {
        img.text_fixups = sites
            .into_iter()
            .map(|site| crate::Fixup { site, ..fixup })
            .collect();
        img.text_fixups[0].addend += img.data_fixups[0].addend;
        img.data_fixups[0].addend ^= 4;
        img.write_and_digest_over_ref(&mut file, &mut state, None)
            .unwrap();
        let mut expected = img.clone();
        expected.text_fixups.sort_by_key(|f| f.site);
        assert_eq!(file.get_ref(), &expected.encode());
    }
}
