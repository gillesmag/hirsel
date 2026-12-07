//! Stable-key cell placement laws.
use super::*;

/// Derived by hand: in a table of 8 slots the two cells homed at 7 take 7 and wrap
/// to 0, so the cell homed at 0 takes 1. In a full table of 4, the run from 2 wraps.
#[test]
fn cells_homed_past_the_end_wrap_ahead_of_the_cells_homed_at_the_start() {
    assert_eq!(cells::slots(&[0, 7, 7], 8), [1, 7, 0]);
    assert_eq!(cells::slots(&[2, 2, 3, 3], 4), [2, 3, 0, 1]);
}

/// A key whose home in a table of 8 slots is `home`.
fn homed(home: u64, tag: u8) -> ContentHash {
    let mut key = [tag; 32];
    key[..8].copy_from_slice(&(home << 61).to_le_bytes());
    ContentHash(key)
}

/// Derived by hand: three 16-byte cells homed at 1, 2 and 5 of an 8-slot table take
/// those slots. A fourth homed at 1 with a greater key takes 2 and pushes the cell
/// of 2 to 3; the cell of 5 stays. In any order of the items the placement is the
/// one a clean placement of the four gives.
#[test]
fn a_colliding_insert_moves_only_the_run_it_joins() {
    let cell = |key| cells::Item {
        key,
        align: 16,
        len: 16,
    };
    let (a, b, c, x) = (homed(1, 1), homed(2, 2), homed(5, 3), homed(1, 9));
    let before = cells::place(&[cell(a), cell(b), cell(c)], hirsel_mod::Density::Edit, 16);
    assert_eq!(
        before.unwrap(),
        cells::Placed {
            offsets: vec![16, 32, 80],
            len: 128
        }
    );
    for order in [[x, c, a, b], [b, a, x, c], [c, b, a, x]] {
        let items = order.map(cell);
        let placed = cells::place(&items, hirsel_mod::Density::Edit, 16).unwrap();
        let at = |key| placed.offsets[order.iter().position(|&k| k == key).unwrap()];
        assert_eq!(
            (at(a), at(x), at(b), at(c), placed.len),
            (16, 32, 48, 80, 128)
        );
    }
    assert!(cells::place(&[cell(a), cell(a)], hirsel_mod::Density::Edit, 16).is_err());
}

/// An entry that calls `callees`, and one member for each callee.
fn callers(callees: &[String]) -> Vec<Vec<u8>> {
    let mut entry = x86();
    let mut code: Vec<u8> = callees.iter().flat_map(|_| [0xe8, 0, 0, 0, 0]).collect();
    code.push(0xc3);
    let text = section(&mut entry, ".text.entry", SectionKind::Text, &code, 16);
    symbol(&mut entry, ENTRY, Some((text, code.len() as u64)), true);
    for (i, callee) in callees.iter().enumerate() {
        let target = symbol(&mut entry, callee, None, true);
        relocate(
            &mut entry,
            text,
            5 * i as u64 + 1,
            target,
            elf::R_X86_64_PLT32,
            -4,
        );
    }
    let mut objects = vec![entry.write().unwrap()];
    for callee in callees {
        let mut obj = x86();
        let text = section(&mut obj, ".text", SectionKind::Text, &[0xc3], 16);
        symbol(&mut obj, callee, Some((text, 1)), true);
        objects.push(obj.write().unwrap());
    }
    objects
}

/// A class that crosses a capacity and comes back links to the bytes a clean link
/// gives at each step. Derived by hand: four 1-byte callees take the 16-byte class
/// with 8 slots and the entry the 32-byte class with 2, past the page of stubs;
/// a fifth callee doubles the 16-byte table.
#[test]
fn a_capacity_threshold_crossed_and_recrossed_links_as_a_clean_link() {
    let h = Header {
        density: hirsel_mod::Density::Edit,
        ..header()
    };
    let mut layout = Layout::default();
    let mut images = Vec::new();
    for n in [4, 5, 4] {
        let callees: Vec<String> = (0..n).map(|i| format!("f{i}")).collect();
        let objects = callers(&callees);
        let refs: Vec<&[u8]> = objects.iter().map(Vec::as_slice).collect();
        let clean = link(h, &refs, &root(), vec![], None).unwrap().encode();
        let members: Vec<_> = objects
            .iter()
            .map(|raw| Arc::new(LinkMember::read(raw).unwrap()))
            .collect();
        let retained = link_members(h, &members, &root(), vec![], None, Some(&mut layout))
            .unwrap()
            .encode();
        assert_eq!(retained, clean, "{n}");
        let module = Module::parse(&clean).unwrap();
        let table = if n == 4 { 8 } else { 16 };
        assert_eq!(module.text().len(), 8192 + 16 * table + 2 * 32, "{n}");
        images.push(clean);
    }
    assert_eq!(images[0], images[2]);
}

/// Member order never reaches the bytes: not through placement, a constant's
/// copy, or the weak definition two members of one name set give.
#[test]
fn a_permutation_of_the_members_links_to_equal_bytes() {
    let h = Header {
        density: hirsel_mod::Density::Edit,
        ..header()
    };
    let callees: Vec<String> = ["f0", "f1", "f2", "shared"].map(String::from).to_vec();
    let mut objects = callers(&callees[..3]);
    // The entry calls `shared` too, through its fourth call.
    objects[0] = callers(&callees).swap_remove(0);
    for (i, object) in objects.iter_mut().enumerate().skip(1) {
        let mut obj = x86();
        let code = [0x48, 0x8d, 0x05, 0, 0, 0, 0, 0xc3];
        let text = section(&mut obj, ".text", SectionKind::Text, &code, 16);
        symbol(&mut obj, &callees[i - 1], Some((text, 8)), true);
        let constant = section(&mut obj, ".rodata", SectionKind::ReadOnlyData, &[7; 8], 8);
        let k = symbol(&mut obj, "k", Some((constant, 8)), false);
        relocate(&mut obj, text, 3, k, elf::R_X86_64_PC32, -4);
        *object = obj.write().unwrap();
    }
    for value in [0x90, 0xf4] {
        let mut obj = x86();
        let text = section(
            &mut obj,
            ".text.shared",
            SectionKind::Text,
            &[value, 0xc3],
            16,
        );
        obj.add_symbol(Symbol {
            name: b"shared".to_vec(),
            value: 0,
            size: 2,
            kind: SymbolKind::Text,
            scope: SymbolScope::Linkage,
            weak: true,
            section: Home::Section(text),
            flags: SymbolFlags::None,
        });
        objects.push(obj.write().unwrap());
    }
    let link_in = |order: &[usize]| {
        let refs: Vec<&[u8]> = order.iter().map(|&i| objects[i].as_slice()).collect();
        link(h, &refs, &root(), vec![], None).unwrap().encode()
    };
    let first = link_in(&[0, 1, 2, 3, 4, 5]);
    for order in [[5, 4, 3, 2, 1, 0], [2, 4, 0, 5, 1, 3], [4, 5, 1, 0, 3, 2]] {
        assert_eq!(link_in(&order), first, "{order:?}");
    }
}

/// An in-place `Layout::edit` supplies dirty bands to `write_and_digest_over` so
/// repeated edits (and reverting an edit back to base) hash only the changed blocks
/// and match a clean link's bytes and cold `hirsel_mod::digest`.
#[test]
fn layout_edit_incremental_write_hashes_only_dirty_blocks_and_matches_clean() {
    use std::io::Cursor;

    let h = Header {
        density: hirsel_mod::Density::Edit,
        ..header()
    };
    let make_callee = |name: &str, fill: u8| {
        let mut obj = x86();
        let mut code = vec![fill; 2048];
        code[2047] = 0xc3;
        let text = section(&mut obj, ".text", SectionKind::Text, &code, 16);
        symbol(&mut obj, name, Some((text, code.len() as u64)), true);
        Arc::new(LinkMember::read(&obj.write().unwrap()).unwrap())
    };
    let callees: Vec<String> = (0..32).map(|i| format!("fn_{i}")).collect();
    let entry_raw = callers(&callees).swap_remove(0);
    let entry = Arc::new(LinkMember::read(&entry_raw).unwrap());
    let mut members: Vec<Arc<LinkMember>> = std::iter::once(entry)
        .chain(callees.iter().map(|name| make_callee(name, 0x90)))
        .collect();

    let mut layout = Layout::default();
    let mut file = Cursor::new(Vec::new());
    let mut state: Option<hirsel_mod::WriteState> = None;

    // Cold link and write.
    let img0 = link_members(h, &members, &root(), vec![], None, Some(&mut layout)).unwrap();
    let w0 = img0
        .write_and_digest_over(&mut file, &mut state, layout.dirty())
        .unwrap();
    layout.record_written(state.as_ref().unwrap().id());
    assert_eq!(w0.hashed, w0.blocks);
    assert!(w0.blocks >= 8);

    // Edit callee 3 in place (same size), then edit callee 9, then revert callee 3.
    for (idx, fill) in [(4usize, 0x91u8), (10, 0x92), (4, 0x90)] {
        members[idx] = make_callee(&callees[idx - 1], fill);
        let img = link_members(h, &members, &root(), vec![], None, Some(&mut layout)).unwrap();
        assert!(layout.refusal().is_none());
        let w = img
            .write_and_digest_over(&mut file, &mut state, layout.dirty())
            .unwrap();
        layout.record_written(state.as_ref().unwrap().id());
        // Only the edited text block(s) (and Sites if nonempty) are hashed — never
        // the whole module.
        assert!(
            w.hashed <= 4 && w.hashed < w.blocks,
            "hashed={} blocks={}",
            w.hashed,
            w.blocks
        );
        let raw_refs: Vec<&[u8]> = members.iter().map(|m| m.raw()).collect();
        let clean = link(h, &raw_refs, &root(), vec![], None).unwrap().encode();
        assert_eq!(file.get_ref().as_slice(), clean.as_slice());
        assert_eq!(w.digest, hirsel_mod::digest(&clean));
    }
}
