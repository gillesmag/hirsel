use hirsel_config_schema::{pkg_v1, product_v1, toolchain_v1};
use sha2::{Digest, Sha256};
use std::{
    env,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};

#[path = "src/vendor.rs"]
mod vendor;

fn core_sources(root: &Path, dir: &Path, paths: &mut Vec<(String, String)>) {
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            if dir != root || entry.file_name() != "tests" {
                core_sources(root, &path, paths);
            }
        } else if path.extension().is_some_and(|e| e == "hirsel") {
            let file = path.strip_prefix(root).unwrap().to_str().unwrap();
            let module = file.strip_suffix(".hirsel").unwrap();
            paths.push((file.replace('\\', "/"), module.replace('\\', "/")));
        }
    }
}

fn package(
    root: &Path,
    symbol: &str,
    files: &[(String, String)],
    generated: &mut String,
) -> [u8; 32] {
    println!("cargo:rerun-if-changed={}", root.display());
    let mut hash = Sha256::new();
    hash.update(b"hirsel.bundled-library.v2");
    hash.update(symbol.as_bytes());
    generated.push_str(&format!("pub const {symbol}: &[LibrarySource] = &[\n"));
    for (file, module) in files {
        let source = fs::read_to_string(root.join(file)).unwrap();
        for part in [file, module, &source] {
            hash.update((part.len() as u64).to_le_bytes());
            hash.update(part.as_bytes());
        }
        writeln!(generated, "({file:?}, {module:?}, {source:?}),").unwrap();
    }
    generated.push_str("];\n");
    hash.finalize().into()
}

/// The toolchain is not built yet, so this is a discovery read: the structure
/// alone ([`hirsel_config_schema::Config::structure`]).
fn manifest<T: hirsel_config_schema::Config>(path: &Path) -> T {
    println!("cargo:rerun-if-changed={}", path.display());
    T::structure(&fs::read(path).unwrap())
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// A toolchain package's binding as the generated table spells it: the bound package's name
/// and major, and the root of a pinned published package.
type Binding = (String, u32, Option<[u8; 32]>);

fn pin(path: &Path, alias: &str, root: &str) -> [u8; 32] {
    let digits = root
        .strip_prefix("sha256:")
        .filter(|hex| {
            hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })
        .unwrap_or_else(|| {
            panic!(
                "{}: dependencies.{alias}: {root:?} is not a sha256 root",
                path.display()
            )
        });
    let mut pinned = [0u8; 32];
    for (i, byte) in pinned.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&digits[2 * i..2 * i + 2], 16).unwrap();
    }
    pinned
}

/// A toolchain or helper package binds std, a sibling toolchain package by its own name, or
/// a published package at a pinned root that `core/vendor` holds.
fn installed_row(path: &Path, installed: &[String]) -> (String, u32, Vec<Binding>) {
    let package: pkg_v1::Package = manifest(path);
    let major: u32 = package
        .version
        .split('.')
        .next()
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| panic!("{}: invalid version {:?}", path.display(), package.version));
    let mut bindings = Vec::new();
    for (alias, binding) in package.dependencies {
        use pkg_v1::Dependency::{Path, Published, Toolchain};
        bindings.push(match binding {
            Toolchain {
                package,
                major,
                authority,
            } if authority.is_empty() && package == alias => (package, major, None),
            Path {
                package,
                major,
                path: relative,
                ..
            } if package == alias
                && relative == format!("../{alias}")
                && installed.contains(&alias) =>
            {
                (package, major, None)
            }
            Published {
                package,
                major,
                root,
                ..
            } => (package, major, Some(pin(path, &alias, &root))),
            _ => panic!(
                "{}: dependencies.{alias}: an installed package binds std, a sibling toolchain package or a pinned published package",
                path.display()
            ),
        });
    }
    bindings.sort_unstable();
    (package.name, major, bindings)
}

/// Every root the toolchain's packages pin, one per published identity, each held in
/// `core/vendor`; the vendored store's entries are embedded as `PINNED` and its commit records,
/// by the digest of their git source's spelling, as `PINNED_RECORDS`.
fn pinned(core: &Path, rows: &[(String, Vec<Binding>)], out: &Path, generated: &mut String) {
    let mut roots = std::collections::BTreeMap::new();
    for (package, bindings) in rows {
        for (name, major, root) in bindings {
            let Some(root) = root else { continue };
            if let Some((other, earlier)) = roots.insert((name, major), (package, *root))
                && earlier != *root
            {
                panic!(
                    "{other} and {package} pin {name}@{major} to {} and {}; the toolchain pins one root per identity",
                    vendor::spelling(&earlier),
                    vendor::spelling(root)
                );
            }
        }
    }
    let directory = core.join("vendor");
    println!("cargo:rerun-if-changed={}", directory.display());
    let vendor::Vendored { entries, records } =
        vendor::read(&directory).unwrap_or_else(|error| panic!("{error}"));
    for ((name, major), (package, root)) in &roots {
        assert!(
            entries.contains_key(root),
            "{package} pins {name}@{major} to {}, which core/vendor does not hold; run core/tools/toolchain_pins.py",
            vendor::spelling(root)
        );
    }
    let copies = out.join("vendor");
    fs::create_dir_all(&copies).unwrap();
    generated.push_str("pub const PINNED: &[([u8; 32], &[u8])] = &[\n");
    for (root, content) in entries {
        let name = vendor::spelling(&root)[7..].to_owned();
        fs::write(copies.join(&name), content).unwrap();
        writeln!(
            generated,
            "    ({root:?}, include_bytes!(concat!(env!(\"OUT_DIR\"), \"/vendor/{name}\"))),"
        )
        .unwrap();
    }
    generated.push_str("];\n");
    generated.push_str("pub const PINNED_RECORDS: &[([u8; 32], [u8; 32])] = &[\n");
    for (source, root) in records {
        writeln!(generated, "    ({source:?}, {root:?}),").unwrap();
    }
    generated.push_str("];\n");
}

fn toolchain_packages(
    core: &Path,
    product: &product_v1::Product,
    out: &Path,
    generated: &mut String,
) {
    let programs = core.join("programs");
    let inventory: toolchain_v1::Packages = manifest(&programs.join("toolchain-packages.hcfg"));
    assert!(
        !inventory.packages.iter().any(|name| name == "std"),
        "toolchain-packages.hcfg: std@1 has its own source inventory and binds no published package"
    );
    generated.push_str(
        "type ToolchainId = (&'static str, u32);\n\
         type ToolchainBinding = (&'static str, u32, Option<[u8; 32]>);\n\
         pub const TOOLCHAIN: &[(ToolchainId, &[ToolchainBinding])] = &[\n    ((\"std\", 1), &[]),\n",
    );
    let mut rows = Vec::new();
    for name in &inventory.packages {
        let path = programs.join(name).join("hirsel.hcfg");
        let (bound, major, bindings) = installed_row(&path, &inventory.packages);
        assert_eq!(&bound, name, "{}", path.display());
        writeln!(generated, "    (({name:?}, {major}), &{bindings:?}),").unwrap();
        rows.push((bound, bindings));
    }
    generated.push_str(
        "];\npub const HELPER_PACKAGES: &[(&str, ToolchainId, &[ToolchainBinding])] = &[\n",
    );
    let directories: std::collections::BTreeSet<_> = product
        .helpers
        .iter()
        .filter(|(_, helper)| helper.source_workspace.is_none())
        .filter_map(|(_, helper)| helper.package.as_ref())
        .collect();
    for dir in directories {
        assert_eq!(
            Path::new(dir).file_name().and_then(|p| p.to_str()),
            Some(dir.as_str()),
            "invalid helper package directory"
        );
        let (name, major, bindings) =
            installed_row(&programs.join(dir).join("hirsel.hcfg"), &inventory.packages);
        writeln!(
            generated,
            "    ({dir:?}, ({name:?}, {major}), &{bindings:?}),"
        )
        .unwrap();
        rows.push((name, bindings));
    }
    generated.push_str("];\n");
    pinned(core, &rows, out, generated);
}

fn main() {
    let root = Path::new(&env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../core");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let mut generated = String::new();
    let core_root = root.join("core");
    let mut core_sources_list = Vec::new();
    core_sources(&core_root, &core_root, &mut core_sources_list);
    core_sources_list.sort_unstable_by(|a, b| a.1.cmp(&b.1));
    let core = package(&core_root, "SOURCES", &core_sources_list, &mut generated);
    let std_root = root.join("std");
    let mut std_sources = hirsel_config_schema::std_sources(&std_root)
        .unwrap_or_else(|error| panic!("{}: {error}", std_root.display()));
    for (_, module) in &mut std_sources {
        *module = module.replace('.', "/");
    }
    let std = package(&std_root, "STD_SOURCES", &std_sources, &mut generated);
    for (name, symbol) in [("store", "STORE_SOURCES"), ("runner", "RUNNER_SOURCES")] {
        let directory = root.join("programs").join(name);
        let manifest: pkg_v1::Package = manifest(&directory.join("hirsel.hcfg"));
        generated.push_str(&format!("pub const {symbol}: &[(&str, &str, &str)] = &[\n"));
        let mut sources = manifest.sources;
        sources.sort_unstable();
        for (file, module) in sources {
            let path = directory.join(&file);
            println!("cargo:rerun-if-changed={}", path.display());
            let source = fs::read_to_string(path).unwrap();
            generated.push_str(&format!("({file:?}, {module:?}, {source:?}),\n"));
        }
        generated.push_str("];\n");
    }
    let frame_schema = root.join("programs/runner/frame-schema.bin");
    println!("cargo:rerun-if-changed={}", frame_schema.display());
    let schema = fs::read(frame_schema).unwrap();
    generated.push_str(&format!("pub const FRAME_SCHEMA: &[u8] = &{schema:?};\n"));
    let mut combined = Sha256::new();
    combined.update(b"hirsel.bundled-core-std.v1");
    combined.update(core);
    combined.update(std);
    generated.push_str(&format!(
        "pub const DIGEST: [u8;32] = {core:?};\npub const STD_DIGEST: [u8;32] = {:?};\n",
        <[u8; 32]>::from(combined.finalize())
    ));
    let repository = root.parent().unwrap();
    let product: product_v1::Product =
        manifest(&repository.join("tools/toolchain-dist/product.hcfg"));
    toolchain_packages(&root, &product, &out, &mut generated);
    for (symbol, name) in [
        ("LAUNCHER_SOCKET", product.sockets.launcher),
        ("OPERATOR_SOCKET", product.sockets.operator),
    ] {
        writeln!(generated, "pub const {symbol}: &str = {name:?};").unwrap();
    }
    let common = Sha256::new_with_prefix(generated.as_bytes());
    let target = env::var("TARGET").expect("Cargo target triple");
    let target_os = env::var("CARGO_CFG_TARGET_OS").expect("Cargo target OS");
    let mut darwin_library = None;
    writeln!(
        generated,
        "const COMMON_DIGEST: [u8; 32] = {:?};",
        <[u8; 32]>::from(common.clone().finalize())
    )
    .unwrap();
    generated.push_str("const DARWIN_DIGESTS: &[(&str, [u8; 32])] = &[\n");
    for (triple, host) in product.hosts {
        if !triple.ends_with("-apple-darwin") {
            continue;
        }
        let declaration = format!(
            "pub const DARWIN_LLVM_LIBRARY: &str = {:?};\n",
            host.llvm_library
        );
        let mut digest = common.clone();
        digest.update(declaration.as_bytes());
        writeln!(
            generated,
            "    ({triple:?}, {:?}),",
            <[u8; 32]>::from(digest.finalize())
        )
        .unwrap();
        if target_os == "macos" && triple == target {
            darwin_library = Some(declaration);
        }
    }
    generated.push_str("];\n");
    if target_os == "macos" {
        generated.push_str(&darwin_library.expect("registered macOS compiler host"));
    }
    fs::write(out.join("core_sources.rs"), generated).unwrap();
}
