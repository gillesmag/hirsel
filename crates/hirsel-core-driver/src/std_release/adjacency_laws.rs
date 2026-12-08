use super::*;
use crate::native::Link;
use object::write::{Object, Relocation, Symbol, SymbolSection};
use object::{
    Architecture, BinaryFormat, Endianness, SectionKind, SymbolFlags, SymbolKind, SymbolScope,
};
use std::cell::RefCell;

#[derive(Default)]
pub struct Trace {
    pub scanned: usize,
    pub parts: Vec<(ContentHash, ContentHash, Option<ContentHash>)>,
}

thread_local! {
    static TRACE: RefCell<Option<Trace>> = const { RefCell::new(None) };
}

pub fn capture<R>(run: impl FnOnce() -> R) -> (R, Trace) {
    TRACE.set(Some(Trace::default()));
    let result = run();
    (result, TRACE.take().expect("active std selection trace"))
}

pub(super) fn scanned() {
    TRACE.with_borrow_mut(|trace| {
        if let Some(trace) = trace {
            trace.scanned += 1;
        }
    });
}

pub(super) fn selected(objects: &[ObjectProduct]) {
    TRACE.with_borrow_mut(|trace| {
        if let Some(trace) = trace {
            trace.parts.extend(objects.iter().map(|object| {
                let bytes = object.read();
                let debug = object
                    .staged_debug
                    .as_ref()
                    .map(|range| ContentHash::of_bytes(&encode(&range.debug().unwrap()).unwrap()));
                (object.key, ContentHash::of_bytes(&bytes), debug)
            }));
        }
    });
}

#[cfg(test)]
fn elf(name: &str, callee: Option<&str>) -> Vec<u8> {
    let mut object = Object::new(BinaryFormat::Elf, Architecture::X86_64, Endianness::Little);
    let section = object.add_section(
        vec![],
        format!(".text.{name}").into_bytes(),
        SectionKind::Text,
    );
    let code: &[u8] = if callee.is_some() {
        &[0xe8, 0, 0, 0, 0, 0xc3]
    } else {
        &[0xc3]
    };
    object.append_section_data(section, code, 1);
    object.add_symbol(Symbol {
        name: name.into(),
        value: 0,
        size: code.len() as u64,
        kind: SymbolKind::Text,
        scope: SymbolScope::Linkage,
        weak: false,
        section: SymbolSection::Section(section),
        flags: SymbolFlags::None,
    });
    if let Some(callee) = callee {
        let symbol = object.add_symbol(Symbol {
            name: callee.into(),
            value: 0,
            size: 0,
            kind: SymbolKind::Unknown,
            scope: SymbolScope::Unknown,
            weak: false,
            section: SymbolSection::Undefined,
            flags: SymbolFlags::None,
        });
        object
            .add_relocation(
                section,
                Relocation {
                    offset: 1,
                    symbol,
                    addend: -4,
                    flags: object::RelocationFlags::Elf {
                        r_type: object::elf::R_X86_64_PLT32,
                    },
                },
            )
            .unwrap();
    }
    object.write().unwrap()
}

#[cfg(test)]
fn write_part(side: &StdSide, i: usize, callee: Option<&str>, legacy: bool) {
    let parts = &side.parts;
    let store = parts.store.as_ref().unwrap();
    let part = &parts.parts[i];
    let key = part_name(side.key, i).unwrap();
    let private = private_names(&parts.parts, &parts.exports);
    let (object, names) = finish(
        key,
        part,
        &elf(&part.name, callee),
        &parts.exports[0],
        &private[0],
    )
    .unwrap();
    let rewritten = |name: &str| {
        if private[0].contains(name.as_bytes()) {
            format!("{name}{STD_NAMESPACE}").into_bytes()
        } else {
            name.as_bytes().to_vec()
        }
    };
    assert!(names.defined.contains(&rewritten(&part.name)));
    assert_eq!(
        names.referenced,
        callee.into_iter().map(rewritten).collect::<Vec<_>>()
    );

    match (parts.prebuilt, legacy) {
        (true, false) => stored::write_prebuilt_object(store, key, &object, &names).unwrap(),
        (true, true) => stored::write_legacy_object(store, key, &object),
        (false, false) => {
            native_object::publish_std(store, key, &object, &names).unwrap();
        }
        (false, true) => {
            native_object::publish(store, key, &object).unwrap();
        }
    }
}

#[cfg(test)]
#[test]
fn std_adjacency_preserves_reach_after_a_provider_changes() {
    let dir = tempfile::tempdir().unwrap();
    let options = NativeOptions::development(
        hirsel_compiler_id::IDENTITY,
        "x86_64-unknown-linux-gnu".to_owned(),
        Default::default(),
        Link::Driver(Default::default()),
        dir.path().join("out"),
        dir.path().join("cas"),
    );
    let store = Store::cas(&options.cas).unwrap();
    let spool = crate::native::object_product::Spool::new(&store);
    let legacy_store = Store::cas(&dir.path().join("legacy")).unwrap();
    let root = Identity::plain(DefPath::core("adjacency"));
    let program = {
        let bytes = elf("program", Some("entry"));
        let bare = Bare::of(&bytes);
        [ObjectProduct::shared(
            (root.clone(), bare.address),
            &store,
            (bare, bytes.into()),
            None,
            false,
        )]
    };
    for prebuilt in [false, true] {
        let key = ContentHash::of_bytes(if prebuilt { b"installed" } else { b"source" });
        let open_side = |store: &Store| StdSide {
            key,
            roots: BTreeSet::from([root.clone()]),
            summaries: Default::default(),
            points: Default::default(),
            lent: Vec::new(),
            lowered: 0,
            parts: StdParts {
                key,
                prebuilt,
                instance: Some(root.clone()),
                store: Some(store.side(key)),
                exports: vec![BTreeSet::from(["entry".into()])],
                parts: ["leaf", "entry", "relay", "replacement"]
                    .map(|name| StdPart {
                        name: name.to_owned(),
                        strong: true,
                        module: 0,
                    })
                    .into(),
            },
        };
        let legacy = open_side(&legacy_store);
        let indexed = open_side(&store);
        for (i, reference) in [(0, Some("relay")), (1, Some("relay")), (3, None)] {
            write_part(&legacy, i, reference, true);
            write_part(&indexed, i, reference, false);
        }

        // entry reaches relay first. leaf reaches relay again, forming a cycle.
        // Replacing relay's object under the same demand drops leaf, adds replacement
        // and changes the reached object order.
        for (callee, expected) in [("leaf", [0, 1, 2]), ("replacement", [1, 2, 3])] {
            write_part(&legacy, 2, Some(callee), true);
            write_part(&indexed, 2, Some(callee), false);
            let select = |side: &StdSide| {
                let (parts, trace) =
                    capture(|| side.objects(&program, &options, (&store, &spool)).unwrap());
                assert_eq!(
                    parts.iter().map(|part| part.key).collect::<Vec<_>>(),
                    expected.map(|i| part_name(key, i).unwrap()),
                );
                let bytes = parts
                    .into_iter()
                    .map(|part| {
                        (
                            part.identity,
                            part.read(),
                            encode(&part.staged_debug().unwrap()).unwrap(),
                        )
                    })
                    .collect::<Vec<_>>();
                (bytes, trace.scanned)
            };
            let (cold, scans) = select(&legacy);
            assert_eq!(scans, 3);
            let (warm, scans) = select(&indexed);
            assert_eq!(scans, 0);
            assert_eq!(cold, warm);
        }
        let missing: &str = &format!("missing{STD_NAMESPACE}");
        for (side, legacy) in [(&legacy, true), (&indexed, false)] {
            write_part(side, 2, Some(missing), legacy);
            let error = side
                .objects(&program, &options, (&store, &spool))
                .err()
                .unwrap();
            assert!(matches!(error, NativeStop::Emit { message, .. }
                if message == format!("no part of the release std defines {missing}")));
        }
    }
}
