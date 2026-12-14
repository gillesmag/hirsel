//! Typed inputs shared by driver unit tests and CLI integration fixtures.
pub mod admission;

/// Run one fixture with an extra pass after release optimization.
pub fn with_release_pass<T>(pass: fn(&mut hirsel_core_ir::Module), run: impl FnOnce() -> T) -> T {
    struct Restore(Option<fn(&mut hirsel_core_ir::Module)>);
    impl Drop for Restore {
        fn drop(&mut self) {
            crate::native::RELEASE_PASS.set(self.0);
        }
    }
    let _restore = Restore(crate::native::RELEASE_PASS.replace(Some(pass)));
    run()
}

/// Observe the actual toolchain while selecting a different target for emission.
pub fn select_mismatched_target(options: &mut NativeOptions, target: &str) -> std::io::Result<()> {
    let inputs = crate::tool_inputs::toolchain(&options.link, &options.target, &options.runtime)?;
    options.observed = Some(std::sync::Arc::new(inputs));
    options.target = target.to_owned();
    Ok(())
}

use crate::{native::Backend, native::Link, native::NativeOptions};
use hirsel_core_ids::CompilerIdentity;
use std::path::{Path, PathBuf};

pub fn test_link() -> Link {
    Link::Driver(PathBuf::from(std::env::var_os("LLVM_SYS_231_PREFIX").unwrap()).join("bin/clang"))
}

pub fn native_options(identity: CompilerIdentity, backend: Backend, dir: &Path) -> NativeOptions {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let runtime =
        root.join(std::env::var_os("HIRSEL_CORE_RT_ARCHIVE").expect("native runtime archive"));
    let mut options = NativeOptions::development(
        identity,
        crate::host::HOST_TARGET.triple().into(),
        runtime,
        test_link(),
        dir.join("program"),
        dir.join("cas"),
    );
    options.backend = backend;
    options.root_limit = 1_048_576;
    options.instance_limit = 256;
    options
}

/// Install only the ordinary native link kit for a fixture-supplied runtime.
pub fn installed_fixture_link(kit: &Path, root: &Path) -> std::io::Result<Link> {
    let linker = std::fs::read(kit.join("ld.lld"))?;
    let archive_bin = test_link().driver().parent().unwrap().to_path_buf();
    let recipe = crate::tool_inputs::install_recipe(
        kit,
        &linker,
        &archive_bin,
        crate::host::HOST_TARGET.triple(),
        root,
    )?;
    Ok(Link::Installed(root.join(recipe)))
}

pub fn source_request(
    inputs: hirsel_core_resolve::CorpusManifest,
    dir: &Path,
) -> crate::CheckRequest {
    crate::CheckRequest {
        manifest: None,
        inputs,
        store: dir.join("store"),
        library: crate::LibraryInput::Sources,
        entry: Some(hirsel_core_ids::DefPath::from_full("app@1/main/main").unwrap()),
    }
}

#[cfg(any(test, feature = "native-test-fixtures"))]
/// A Place with both NET-11 and STS reachable must link without a resolver.
/// Inspect both tables because static PIE has no imported libc functions.
pub fn assert_no_place_resolver(image: &std::path::Path) {
    use object::{Object, ObjectSymbol};
    let bytes = std::fs::read(image).unwrap();
    let file = object::File::parse(&*bytes).unwrap();
    let mut forbidden = std::collections::BTreeSet::new();
    for symbol in file.symbols().chain(file.dynamic_symbols()) {
        let Ok(name) = symbol.name() else { continue };
        let name = name.split('@').next().unwrap().trim_start_matches('_');
        if matches!(
            name,
            "getaddrinfo" | "freeaddrinfo" | "getnameinfo" | "getipnodebyname"
        ) || name.starts_with("gethostby")
            || (name.starts_with("nss_") && name.contains("gethostby"))
            || [
                "res_query",
                "res_nquery",
                "res_search",
                "res_nsearch",
                "res_send",
                "res_nsend",
            ]
            .iter()
            .any(|prefix| name.starts_with(prefix))
        {
            forbidden.insert(name);
        }
    }
    assert!(
        forbidden.is_empty(),
        "{} contains Place-side resolver symbols: {forbidden:?}",
        image.display()
    );
}

pub fn check_static_pie(path: &Path, machine: object::elf::Machine, stripped: bool) {
    use object::read::elf::{Dyn, ElfFile64, FileHeader, ProgramHeader};
    use object::{Object, ObjectSymbol, RelocationFlags, SymbolKind, elf};

    let bytes = std::fs::read(path).unwrap();
    let image = ElfFile64::<object::LittleEndian>::parse(&*bytes).unwrap();
    let endian = image.endian();
    let header = image.elf_header();
    assert_eq!(header.e_type(endian), elf::ET_DYN);
    assert_eq!(header.e_machine(endian), machine);
    let segments = image.elf_program_headers();
    assert!(
        !segments
            .iter()
            .any(|ph| ph.p_type(endian) == elf::PT_INTERP),
        "Place requires an interpreter"
    );
    let exec: Vec<_> = segments
        .iter()
        .filter(|ph| {
            ph.p_type(endian) == elf::PT_LOAD && ph.p_flags(endian) & elf::PF_X == elf::PF_X
        })
        .collect();
    assert_eq!(exec.len(), 1);
    assert_eq!(exec[0].p_flags(endian), elf::PF_R | elf::PF_X);
    let tls = segments
        .iter()
        .find(|ph| ph.p_type(endian) == elf::PT_TLS)
        .unwrap();
    assert!(tls.p_filesz(endian) > 0 && tls.p_memsz(endian) > tls.p_filesz(endian));
    for ph in segments {
        if let Some(entries) = ph.dynamic(endian, &*bytes).unwrap() {
            for entry in entries {
                assert_ne!(entry.tag(endian), elf::DT_NEEDED);
                assert_ne!(entry.tag(endian), elf::DT_TEXTREL);
            }
        }
    }
    if stripped {
        assert!(image.section_by_name(".symtab").is_none());
        assert!(image.section_by_name(".strtab").is_none());
    } else {
        let mut tls_symbols = 0;
        for symbol in image
            .symbols()
            .filter(|s| s.kind() == SymbolKind::Tls && !s.is_undefined())
        {
            assert!(
                symbol.address().checked_add(symbol.size()).unwrap() <= tls.p_memsz(endian),
                "{:?}",
                symbol.name()
            );
            tls_symbols += 1;
        }
        assert!(tls_symbols > 0);
    }
    let allowed = match machine {
        elf::EM_X86_64 => [elf::R_X86_64_RELATIVE, elf::R_X86_64_IRELATIVE],
        elf::EM_AARCH64 => [elf::R_AARCH64_RELATIVE, elf::R_AARCH64_IRELATIVE],
        _ => unreachable!(),
    };
    for (_, relocation) in image.dynamic_relocations().into_iter().flatten() {
        assert!(
            matches!(relocation.flags(), RelocationFlags::Elf { r_type } if allowed.contains(&r_type)),
            "{relocation:?}"
        );
    }
}
pub fn link_closure_identity(
    link: &crate::native::Link,
    target: &str,
    runtime: &std::path::Path,
) -> std::io::Result<hirsel_core_ids::ContentHash> {
    let (tools, recipe) = crate::tool_inputs::toolchain(link, target, runtime)?;
    Ok(crate::tool_inputs::link_closure(
        recipe.identity,
        tools.runtime,
    ))
}
