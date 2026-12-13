use super::*;
use crate::tests::config;
use crate::{Config, Loader, Refusal, Signature, TARGET};
use hirsel_core_ids::{CODE_IDENTITY_VERSION, ContentHash};
use hirsel_mod::{
    ACTIVATOR, BLOCK, Backend, BindingTable, DESCRIPTOR, Density, Entry, EntryRole, Fixup, Header,
    InstallEntry, Kind, Mask, Module, NO_DESCRIPTOR, PinnedDescriptor, SLOTS, ServingRecipe,
    Source, Span, fixup,
};
use std::cell::Cell;
use std::io;

#[repr(transparent)]
#[derive(Clone, Copy)]
struct ServingLeaf(unsafe extern "C" fn(u64) -> u64);
// SAFETY: transparent wrapper around a function pointer matching the law entry.
unsafe impl Signature for ServingLeaf {
    const DIGEST: ContentHash = ContentHash([0x5a; 32]);
}

const LEAF_ID: ContentHash = ContentHash([0x33; 32]);

extern "C" fn triple(x: u64) -> u64 {
    3 * x
}

#[cfg(target_arch = "x86_64")]
fn leaf_code(slot: i64, k: i64) -> (Vec<u8>, Vec<Fixup>) {
    #[rustfmt::skip]
    let text = vec![
        0x48, 0x8b, 0x05, 0, 0, 0, 0, // 0: mov rax, [rip + slot]
        0x48, 0x83, 0xec, 0x08,       // 7: sub rsp, 8
        0xff, 0xd0,                   // 11: call rax
        0x48, 0x83, 0xc4, 0x08,       // 13: add rsp, 8
        0x48, 0x03, 0x05, 0, 0, 0, 0, // 17: add rax, [rip + k]
        0xc3,                         // 24: ret
    ];
    let fixups = vec![
        Fixup {
            site: 3,
            kind: Kind::Rel32Data,
            bias: 4,
            addend: slot,
        },
        Fixup {
            site: 20,
            kind: Kind::Rel32Data,
            bias: 4,
            addend: k,
        },
    ];
    (text, fixups)
}

#[cfg(target_arch = "aarch64")]
fn leaf_code(slot: i64, k: i64) -> (Vec<u8>, Vec<Fixup>) {
    let words: [u32; 9] = [
        0xa9bf_7bfd, // 0: stp x29, x30, [sp, #-16]!
        0x9000_0010, // 4: adrp x16, slot
        0xf940_0210, // 8: ldr x16, [x16, low 12]
        0xd63f_0200, // 12: blr x16
        0x9000_0010, // 16: adrp x16, k
        0xf940_0210, // 20: ldr x16, [x16, low 12]
        0x8b10_0000, // 24: add x0, x0, x16
        0xa8c1_7bfd, // 28: ldp x29, x30, [sp], #16
        0xd65f_03c0, // 32: ret
    ];
    let fixups = vec![
        Fixup {
            site: 4,
            kind: Kind::PageData,
            bias: 0,
            addend: slot,
        },
        Fixup {
            site: 8,
            kind: Kind::Low12LoadData,
            bias: 0,
            addend: slot,
        },
        Fixup {
            site: 16,
            kind: Kind::PageData,
            bias: 0,
            addend: k,
        },
        Fixup {
            site: 20,
            kind: Kind::Low12LoadData,
            bias: 0,
            addend: k,
        },
    ];
    (
        words.iter().flat_map(|word| word.to_le_bytes()).collect(),
        fixups,
    )
}

#[cfg(target_arch = "x86_64")]
fn nop_byte() -> u8 {
    0x90
}

#[cfg(target_arch = "x86_64")]
fn ret_bytes() -> &'static [u8] {
    &[0xc3]
}

#[cfg(target_arch = "aarch64")]
fn ret_bytes() -> &'static [u8] {
    &[0xc0, 0x03, 0x5f, 0xd6]
}

fn descriptor_identity(path: &str) -> Vec<u8> {
    let canonical = hirsel_core_ids::DefPath::from_full(path)
        .expect("valid DefPath")
        .definition_identity();
    let mut out = Vec::with_capacity(1 + canonical.len() + 2);
    out.push(CODE_IDENTITY_VERSION);
    out.extend_from_slice(canonical.as_bytes());
    out.extend_from_slice(b"()");
    out
}

fn push_descriptor(data: &mut Vec<u8>, pinned: &PinnedDescriptor) -> u32 {
    while !data.len().is_multiple_of(8) {
        data.push(0);
    }
    let at = SLOTS + data.len();
    let carrier_rel = (DESCRIPTOR + pinned.identity.len()).next_multiple_of(8);
    data.extend_from_slice(&0i64.to_le_bytes());
    data.extend_from_slice(&(pinned.identity.len() as u64).to_le_bytes());
    data.extend_from_slice(&(carrier_rel as i64).to_le_bytes());
    data.extend_from_slice(&pinned.identity);
    while (SLOTS + data.len()) < at + carrier_rel {
        data.push(0);
    }
    data.extend_from_slice(&32u64.to_le_bytes());
    data.extend_from_slice(&pinned.revision.0);
    at as u32
}

fn serving_module(density: Density, blocks: usize, edit_byte: u8) -> (Vec<u8>, ServingRecipe) {
    let root = ContentHash([0x11; 32]);
    let schema = ContentHash([0x22; 32]);
    let registration = PinnedDescriptor {
        identity: descriptor_identity("pkg@1/main/reg"),
        revision: ContentHash([0x41; 32]),
    };
    let factory = PinnedDescriptor {
        identity: descriptor_identity("pkg@1/main/factory"),
        revision: ContentHash([0x42; 32]),
    };
    let install_desc = PinnedDescriptor {
        identity: descriptor_identity("pkg@1/main/install"),
        revision: ContentHash([0x43; 32]),
    };
    let prepare_desc = PinnedDescriptor {
        identity: descriptor_identity("pkg@1/main/prepare"),
        revision: ContentHash([0x44; 32]),
    };

    let ret = ret_bytes();
    let mut text = vec![0u8; blocks * BLOCK];
    #[cfg(target_arch = "x86_64")]
    text.fill(nop_byte());
    #[cfg(target_arch = "aarch64")]
    for chunk in text.chunks_exact_mut(4) {
        chunk.copy_from_slice(&0xd503_201fu32.to_le_bytes()); // nop
    }
    text[0..ret.len()].copy_from_slice(ret);
    text[16..16 + ret.len()].copy_from_slice(ret);
    text[32..32 + ret.len()].copy_from_slice(ret);
    text[48..48 + ret.len()].copy_from_slice(ret);
    if blocks > 2 {
        text[2 * BLOCK + 8] = edit_byte;
    }

    let mut data = Vec::new();
    let reg_off = push_descriptor(&mut data, &registration);
    let fac_off = push_descriptor(&mut data, &factory);
    let ins_off = push_descriptor(&mut data, &install_desc);
    let prep_off = push_descriptor(&mut data, &prepare_desc);

    let install_member = ContentHash([0x53; 32]);
    let install_sig = ContentHash([0x63; 32]);
    let prepare_member = ContentHash([0x54; 32]);
    let prepare_sig = ContentHash([0x64; 32]);

    let mut entries = vec![
        Entry {
            role: EntryRole::Activation,
            identity: ContentHash([0x51; 32]),
            signature: ContentHash([0x61; 32]),
            text: 0,
            descriptor: reg_off,
            waits: false,
        },
        Entry {
            role: EntryRole::ServingFactory,
            identity: ContentHash([0x52; 32]),
            signature: ContentHash([0x62; 32]),
            text: 16,
            descriptor: fac_off,
            waits: false,
        },
        Entry {
            role: EntryRole::ClassInstall,
            identity: install_member,
            signature: install_sig,
            text: 32,
            descriptor: ins_off,
            waits: false,
        },
        Entry {
            role: EntryRole::Prepare,
            identity: prepare_member,
            signature: prepare_sig,
            text: 48,
            descriptor: prep_off,
            waits: false,
        },
    ];
    entries.sort_by_key(|e| e.identity);

    let mut spans = vec![
        Span {
            start: 0,
            length: 16,
        },
        Span {
            start: 16,
            length: 16,
        },
        Span {
            start: 32,
            length: 16,
        },
        Span {
            start: 48,
            length: (text.len() - 48) as u32,
        },
    ];
    let names = vec![
        ACTIVATOR.into(),
        "factory".into(),
        hirsel_mod::CLASS_INSTALL.into(),
        hirsel_mod::PREPARE.into(),
    ];
    let _ = &mut spans;
    let data_fixups = vec![
        Fixup {
            site: ins_off,
            kind: Kind::Rel64Text,
            bias: 0,
            addend: 32,
        },
        Fixup {
            site: prep_off,
            kind: Kind::Rel64Text,
            bias: 0,
            addend: 48,
        },
    ];

    let mut image = hirsel_mod::Image {
        header: Header {
            target: TARGET,
            backend: Backend::Cranelift,
            policy: 0,
            abi: hirsel_mod::abi(),
            compiler: ContentHash([2; 32]),
            coreir: root,
            text_align: 64,
            data_align: 64,
            density,
        },
        spans,
        names,
        text,
        data,
        imports: vec![hirsel_mod::row("hirsel_core_alloc").unwrap()],
        text_fixups: vec![],
        data_fixups,
        entries,
        cfi: vec![],
        sites: vec![],
    };
    image
        .append_bindings(
            &mut [],
            BindingTable {
                fact: 16,
                handoff: None,
                key: 32,
                release: 48,
                schema: Some(schema),
                size: 8,
                align: 8,
            },
        )
        .unwrap();

    let recipe = ServingRecipe {
        root,
        registration,
        factory,
        install: InstallEntry {
            member: install_member,
            signature: install_sig,
            descriptor: install_desc,
            waits: false,
        },
        prepare: InstallEntry {
            member: prepare_member,
            signature: prepare_sig,
            descriptor: prepare_desc,
            waits: false,
        },
        schema,
    };
    (image.encode(), recipe)
}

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

#[test]
fn in_place_fixup_matches_reference_and_retraps_on_refusal() {
    if !crate::host::slab() {
        return;
    }
    let loader = Loader::new(Config {
        row: Box::new(|_| Some(triple as *const () as usize)),
        ..config()
    })
    .unwrap();
    let row = hirsel_mod::row("hirsel_core_alloc").unwrap();
    let (slot, k_off) = (8 * i64::from(row), SLOTS as i64);
    let (text, text_fixups) = leaf_code(slot, k_off);
    let mut data = 11u64.to_le_bytes().to_vec();
    data.extend_from_slice(&[0u8; 24]);
    let data_fixups = vec![
        Fixup {
            site: (SLOTS + 8) as u32,
            kind: Kind::Abs64Text,
            bias: 0,
            addend: 0,
        },
        Fixup {
            site: (SLOTS + 16) as u32,
            kind: Kind::Abs64Data,
            bias: 0,
            addend: SLOTS as i64,
        },
        Fixup {
            site: (SLOTS + 24) as u32,
            kind: Kind::Rel64Text,
            bias: 0,
            addend: 0,
        },
    ];
    let img = hirsel_mod::Image {
        header: Header {
            target: TARGET,
            backend: Backend::Cranelift,
            policy: 0,
            abi: hirsel_mod::abi(),
            compiler: ContentHash([2; 32]),
            coreir: ContentHash([0x77; 32]),
            text_align: 64,
            data_align: 64,
            density: Density::Packed,
        },
        spans: vec![Span {
            start: 0,
            length: text.len() as u32,
        }],
        names: vec!["leaf".into()],
        text: text.clone(),
        data,
        imports: vec![row],
        text_fixups,
        data_fixups,
        entries: vec![Entry {
            role: EntryRole::Callable,
            identity: LEAF_ID,
            signature: ServingLeaf::DIGEST,
            text: 0,
            descriptor: NO_DESCRIPTOR,
            waits: false,
        }],
        cfi: vec![],
        sites: vec![],
    };
    let bytes = img.clone().encode();
    let module = Module::parse(&bytes).unwrap();
    let digest = hirsel_mod::digest(&bytes);
    loader.admit(module.header.key(), digest);
    let code: crate::Code<ServingLeaf> = loader.load(&bytes, &LEAF_ID, true).unwrap();

    let (t, d) = (code.image.text, code.image.data);
    let mut ref_text = module.text().to_vec();
    let mut ref_data = module.data().to_vec();
    let slot_at = 8 * row as usize;
    ref_data[slot_at..slot_at + 8].copy_from_slice(&(triple as *const () as u64).to_le_bytes());
    fixup::apply(
        TARGET.arch(),
        (&mut ref_text, t as u64),
        (&mut ref_data, d as u64),
        module.text_fixups(),
        module.data_fixups(),
    )
    .unwrap();

    // SAFETY: `code` keeps the published RX text and RO data live for this read.
    let installed_text = unsafe { std::slice::from_raw_parts(t as *const u8, ref_text.len()) };
    let installed_data = unsafe { std::slice::from_raw_parts(d as *const u8, ref_data.len()) };
    assert_eq!(installed_text, ref_text.as_slice());
    assert_eq!(installed_data, ref_data.as_slice());
    assert_eq!(code.with_entry(|entry| unsafe { (entry.0)(10) }), 41);

    let mut bad = img;
    bad.header.coreir = ContentHash([0x78; 32]);
    #[cfg(target_arch = "x86_64")]
    {
        bad.text[2] = 0x00;
    }
    #[cfg(target_arch = "aarch64")]
    {
        bad.text[4..8].copy_from_slice(&0xd503_201fu32.to_le_bytes());
    }
    let bad_bytes = bad.encode();
    let bad_module = Module::parse(&bad_bytes).unwrap();
    loader.admit(bad_module.header.key(), hirsel_mod::digest(&bad_bytes));
    let before_installed = loader.installed();
    assert_eq!(
        loader.load::<ServingLeaf>(&bad_bytes, &LEAF_ID, true).err(),
        Some(Refusal::Fixup(0))
    );
    assert_eq!(loader.installed(), before_installed);
    let window_text = loader
        .0
        .slab
        .lock()
        .unwrap()
        .window
        .as_ref()
        .unwrap()
        .text
        .0;
    let check_ptr = (loader.0.base + window_text) as *const u8;
    // SAFETY: `window_text` lies inside the mapped RX text band.
    let after_trap = unsafe { std::slice::from_raw_parts(check_ptr, text.len()) };
    #[cfg(target_arch = "x86_64")]
    assert!(after_trap.iter().all(|&b| b == 0xcc));
    #[cfg(target_arch = "aarch64")]
    assert!(after_trap.iter().all(|&b| b == 0x00));
    drop(code);
}

#[test]
fn serving_install_place_uses_file_backed_base_and_preserves_incremental_hotswap() {
    if !crate::host::slab() {
        return;
    }
    let installer = ServingInstaller::new(Config {
        mask: Mask::PROVIDER,
        band_bytes: 32 << 20,
        installed_bytes: 32 << 20,
        ..config()
    })
    .unwrap();

    let (v1, recipe) = serving_module(Density::Edit, 16, 0x90);
    let d1 = hirsel_mod::digest(&v1);
    let held1 = installer.install_place(&recipe, &v1[..], d1).unwrap();
    let (base_digest, base_len, mapped) = installer.base_meta().expect("file-backed base");
    assert_eq!((base_digest, base_len), (d1, v1.len()));
    assert_ne!(
        mapped,
        Some(true),
        "transient backing file remained mapped after install_place"
    );

    let (v2, _) = serving_module(Density::Edit, 16, 0x91);
    let d2 = hirsel_mod::digest(&v2);
    assert_ne!(d1, d2);
    let counted = Counted {
        bytes: &v2,
        read: Cell::new(0),
    };
    let held2 = installer.install_place(&recipe, &counted, d2).unwrap();
    let file2 = Module::parse(&v2).unwrap().geometry().file();
    let expected_read = (file2.front + 32 * file2.blocks + BLOCK) as u64;
    assert_eq!(
        counted.read.get(),
        expected_read,
        "incremental edit should read only front, table, and the single changed block"
    );
    let (base_digest, base_len, mapped) = installer.base_meta().expect("updated file-backed base");
    assert_eq!((base_digest, base_len), (d2, v2.len()));
    assert_ne!(
        mapped,
        Some(true),
        "transient backing file remained mapped after hot-swap install_place"
    );

    let text_off = file2.sections[hirsel_mod::SectionId::Text as usize].0;
    let mut tampered = v2.clone();
    tampered[text_off + BLOCK + 7] ^= 0xff;
    let held2_dup = installer.install_place(&recipe, &tampered[..], d2).unwrap();
    assert!(Arc::ptr_eq(held2_dup.bindings(), held2.bindings()));
    drop(held2_dup);

    installer.loader().quarantine(d2);
    assert_eq!(installer.base_meta(), None);
    assert_eq!(
        installer.install_place(&recipe, &tampered[..], d2).err(),
        Some(Refusal::NotAdmitted)
    );

    let (packed, packed_recipe) = serving_module(Density::Packed, 4, 0x90);
    let dp = hirsel_mod::digest(&packed);
    let held_packed = installer
        .install_place(&packed_recipe, &packed[..], dp)
        .unwrap();
    assert_eq!(installer.base_meta(), None);

    drop((held1, held2, held_packed));
    installer.loader().reclaim().unwrap();
}
