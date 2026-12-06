//! The ELF per-part cut of objects with many definitions: its cost grows
//! with the object, not with the object times its parts, and a malformed
//! section header is refused.
use hirsel_core_ids::ContentHash;
use object::{Object as _, ObjectSection as _};
use std::fmt::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};

/// An x86-64 ELF object of `n` functions, each in its own text section with
/// its own FDE, as a split module generates them.
fn functions(dir: &Path, n: usize) -> Vec<u8> {
    let mut source = String::new();
    for i in 0..n {
        writeln!(
            source,
            ".section .text.f{i},\"ax\",@progbits\n.globl f{i}\n.type f{i},@function\n\
             f{i}:\n.cfi_startproc\nret\n.cfi_endproc\n.size f{i}, .-f{i}"
        )
        .unwrap();
    }
    source.push_str(".section .note.GNU-stack,\"\",@progbits\n");
    let (assembly, object) = (dir.join(format!("{n}.s")), dir.join(format!("{n}.o")));
    std::fs::write(&assembly, source).unwrap();
    let bin =
        std::path::PathBuf::from(std::env::var_os("LLVM_SYS_231_PREFIX").unwrap()).join("bin");
    let status = std::process::Command::new(bin.join("clang"))
        .arg("--target=x86_64-unknown-linux-gnu")
        .arg("-c")
        .arg(&assembly)
        .arg("-o")
        .arg(&object)
        .status()
        .unwrap();
    assert!(status.success());
    std::fs::read(object).unwrap()
}

fn cut(object: &[u8], n: usize) -> Result<Vec<Vec<u8>>, String> {
    let names: Vec<String> = (0..n).map(|i| format!("f{i}")).collect();
    let parts: Vec<_> = names
        .iter()
        .map(|name| (name.as_str(), ContentHash::of_bytes(name.as_bytes())))
        .collect();
    let parts = hirsel_llvm_lazy::core::split_native_object(object, &parts, false, None)?;
    Ok(parts.into_iter().map(|part| part.bytes).collect())
}

/// Cutting every part of an object of n functions, each with an FDE, costs
/// O(n log n): each part takes its own FDE and its relocations from an
/// index built once, where a part that walks the whole `.eh_frame` and its
/// relocations makes the cut at least O(n^2) (V-02; 8x the functions took
/// 137x on that walk). 16x the functions costs about 16x the time; the walk
/// costs over 256x. The bound, 64x, is 4x from each. Each part keeps
/// exactly its own FDE.
#[test]
fn elf_cut_cost_grows_with_the_object_not_its_parts_squared() {
    let dir = tempfile::tempdir().unwrap();
    let time = |n: usize| {
        let object = functions(dir.path(), n);
        let parts = cut(&object, n).unwrap();
        for part in &parts {
            let file = object::File::parse(part.as_slice()).unwrap();
            // Its CIE (17 header bytes, then DW_CFA_def_cfa rsp+8 and
            // DW_CFA_offset rip: 22) and the FDE of its `ret` (17 bytes, no
            // instructions), each padded to 8: 24 + 24.
            assert_eq!(file.section_by_name(".eh_frame").unwrap().size(), 48);
        }
        (0..3)
            .map(|_| {
                let start = Instant::now();
                cut(&object, n).unwrap();
                start.elapsed()
            })
            .min()
            .unwrap()
    };
    let (small, large) = (time(128), time(2048));
    assert!(
        large < small.max(Duration::from_micros(100)) * 64,
        "cutting 2048 parts took {large:?}, 128 took {small:?}"
    );
}

/// A section alignment that is not a power of two, or past 2^16, is refused
/// before a part is laid out by it.
#[test]
fn elf_cut_refuses_malformed_section_alignment() {
    let dir = tempfile::tempdir().unwrap();
    let object = functions(dir.path(), 2);
    let le = |at: usize, len: usize| {
        let mut word = [0u8; 8];
        word[..len].copy_from_slice(&object[at..at + len]);
        u64::from_le_bytes(word) as usize
    };
    // Elf64_Ehdr: e_shoff at 0x28, e_shentsize at 0x3a, e_shnum at 0x3c;
    // Elf64_Shdr: sh_flags at 8, sh_addralign at 0x30.
    let (shoff, shentsize, shnum) = (le(0x28, 8), le(0x3a, 2), le(0x3c, 2));
    let text = (0..shnum)
        .map(|i| shoff + i * shentsize)
        .find(|&h| le(h + 8, 8) & 0x6 == 0x6)
        .unwrap();
    for align in [3u64, 1 << 17, 1 << 63] {
        let mut bad = object.clone();
        bad[text + 0x30..text + 0x38].copy_from_slice(&align.to_le_bytes());
        assert!(cut(&bad, 2).is_err(), "aligned {align}");
    }
}
