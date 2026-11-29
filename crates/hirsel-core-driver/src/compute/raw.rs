//! Internal raw invocation of a selected, checked compute product.
use hirsel_core_ir::{Identity, Module};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

mod emit;

#[derive(Default)]
pub(super) struct Units(std::collections::BTreeMap<Identity, Unit>);

struct Unit {
    module: Module,
    root: hirsel_core_ir::FuncId,
    children: Vec<Identity>,
}

impl Units {
    pub(super) fn retain(
        &mut self,
        id: &Identity,
        module: Module,
        root: hirsel_core_ir::FuncId,
        children: &[Identity],
    ) {
        self.0.insert(
            id.clone(),
            Unit {
                module,
                root,
                children: children.to_vec(),
            },
        );
    }

    /// The admission proof also checks boundary codecs. Only a caller that
    /// encodes or decodes frames needs to include those codecs as link roots.
    pub(super) fn join(mut self, exports: &[Identity]) -> io::Result<Module> {
        let mut pending = exports.to_vec();
        let mut reached = std::collections::BTreeMap::new();
        while let Some(id) = pending.pop() {
            if reached.contains_key(&id) {
                continue;
            }
            let unit = self.0.remove(&id).ok_or_else(|| {
                io::Error::other(format!("missing compute body {}", id.definition))
            })?;
            pending.extend(unit.children);
            reached.insert(id, (unit.module, unit.root));
        }
        let inputs = reached
            .iter_mut()
            .map(|(id, (module, root))| {
                (id, std::borrow::Cow::Owned(std::mem::take(module)), *root)
            })
            .collect();
        hirsel_core_materialize::join_units(inputs, &exports[0])
            .map(|(module, _)| module)
            .map_err(io::Error::other)
    }
}

pub struct ComputeKit {
    /// Absolute path to the pinned Clang bitcode frontend.
    pub clang: PathBuf,
    /// The host directory produced by build-compute-kit.
    pub directory: PathBuf,
}

#[derive(Clone, Copy)]
pub struct ComputeProfile {
    pub memory_pages: u32,
    pub stack_bytes: u32,
    pub cleanup_bytes: u32,
}

#[derive(Clone, Copy)]
pub(super) enum Boundary {
    Words,
    Frame { input_bytes: u32 },
}

fn execute(program: &Path, command: &mut Command) -> io::Result<()> {
    if !program.is_absolute() {
        return Err(io::Error::other(format!(
            "compute tool must have an absolute path: {}",
            program.display()
        )));
    }
    let output = command
        .output()
        .map_err(|e| io::Error::other(format!("{}: {e}", program.display())))?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "{}: {}",
            program.display(),
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    Ok(())
}

/// Lower a fully linked CoreIR module. Source builds obtain this module through
/// compute admission. The raw FW harness also feeds verified instruction fixtures.
pub fn link_module(
    module: &Module,
    exports: &[Identity],
    kit: &ComputeKit,
    profile: ComputeProfile,
) -> io::Result<Vec<u8>> {
    link(module, exports, kit, profile, Boundary::Words)
}

pub(super) fn link(
    module: &Module,
    exports: &[Identity],
    kit: &ComputeKit,
    profile: ComputeProfile,
    boundary: Boundary,
) -> io::Result<Vec<u8>> {
    let bytes = u64::from(profile.memory_pages) * 65536;
    if !(1..=65536).contains(&profile.memory_pages)
        || u64::from(profile.stack_bytes) + u64::from(profile.cleanup_bytes) >= bytes
    {
        return Err(io::Error::other(
            "invalid wasm32 memory or activation stack extent",
        ));
    }
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("compute.c");
    let bitcode = dir.path().join("compute.bc");
    let binary = dir.path().join("compute.wasm");
    let text = emit::program(module, exports, profile, boundary)?;
    std::fs::write(&source, text)?;
    execute(
        &kit.clang,
        Command::new(&kit.clang)
            .args([
                "--target=wasm32-unknown-unknown",
                "-mcpu=mvp",
                "-msign-ext",
                "-mbulk-memory",
                "-mnontrapping-fptoint",
                "-std=c11",
                "-ffp-contract=off",
                "-ffreestanding",
                "-fno-strict-aliasing",
                "-Oz",
                "-flto",
                "-c",
            ])
            .arg(source)
            .arg("-o")
            .arg(&bitcode),
    )?;
    let linker = kit.directory.join("wasm-ld");
    let exports: &[&str] = match boundary {
        Boundary::Words => &["raw_words", "raw_call"],
        Boundary::Frame { .. } => emit::ABI_FUNCTIONS,
    };
    execute(
        &linker,
        Command::new(&linker)
            .args([
                "--no-entry",
                "--gc-sections",
                "--strip-all",
                "--export-memory",
            ])
            .args(exports.iter().map(|name| format!("--export={name}")))
            .arg(format!("--initial-memory={bytes}"))
            .arg(format!("--max-memory={bytes}"))
            .arg(bitcode)
            .arg(kit.directory.join("compute-rt.a"))
            .arg("-o")
            .arg(&binary),
    )?;
    let wasm = std::fs::read(binary)?;
    use hirsel_core_contained::compile::{check_compute, check_compute_abi};
    match boundary {
        Boundary::Words => check_compute(&wasm, profile.memory_pages),
        Boundary::Frame { .. } => check_compute_abi(&wasm, profile.memory_pages),
    }
    .map_err(io::Error::other)?;
    Ok(wasm)
}
