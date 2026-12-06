//! G3's #18-scale fixture and its measurement driver (spec V2 §15, lane L4).
//!
//! `wasm_compute CHECKOUT KIT scale UNITS` generates one package of `UNITS`
//! units. Each unit has eight functions and one droppable type, a record that
//! owns a `List`. One root reaches every unit through a `group` function per 25
//! units. The driver compiles the package
//! through the compute pipeline twice: once cold, then again after one function
//! body changes (P7). It prints the size and wall time of each build. Measure
//! the peak RSS with `/usr/bin/time -f %M` around it, which takes the largest
//! process of the tree: the driver or the kit's clang and wasm-ld.
//! `scale-dform UNITS` builds through the V2 D path at the build's workers
//! (`HIRSEL_JOBS`), and the edited build reuses the cold build's objects: it
//! prints the objects linked and how many were compiled.
//! Full scale is 1,000 units: 8,041 functions and 1,000 droppable types.
use hirsel_core_driver::{
    CheckRequest, Driver, Meter,
    compute::{ComputeKit, ComputeProfile},
};
use hirsel_core_ids::{DefPath, PackageId};
use hirsel_core_resolve::{ModuleSource, PackageManifest};
use std::{error::Error, fmt::Write as _, fs, path::Path, time::Instant};

/// The units one `group` function reaches.
const GROUP: usize = 25;

const PROFILE: ComputeProfile = ComputeProfile {
    memory_pages: 1024,
    stack_bytes: 512 * 1024,
    cleanup_bytes: 32 * 1024,
};

/// The package source. `edited` changes the body of `mix0` alone.
fn source(units: usize, edited: bool) -> String {
    let mut s = String::new();
    for i in 0..units {
        let salt = if edited && i == 0 { units + 1 } else { i };
        let prime = 1_099_511_628_211u64 + 2 * i as u64;
        write!(
            s,
            "type Bag{i} {{\n    items: List[u64],\n    tag: u64,\n}}\n\n\
             fn mix{i}(a: u64, b: u64) -> u64 {{\n    int.wrapping_add(int.wrapping_mul(a ^ b, {prime}u64), {salt}u64)\n}}\n\n\
             fn fill{i}(mut items: List[u64], n: u64) {{\n    let mut k = 0u64\n    while k < n % 8u64 {{\n        let _ = list.push(mut items, mix{i}(k, n))\n        k += 1u64\n    }}\n}}\n\n\
             fn make{i}(n: u64) -> Bag{i} {{\n    let mut items: List[u64] = list.new()\n    fill{i}(mut items, n)\n    Bag{i}(items: items, tag: mix{i}(n, {i}u64))\n}}\n\n\
             fn size{i}(b: Bag{i}) -> u64 {{\n    list.len(b.items)\n}}\n\n\
             fn tag{i}(b: Bag{i}) -> u64 {{\n    b.tag\n}}\n\n\
             fn pick{i}(a: u64, b: u64) -> u64 {{\n    if a < b {{ a }} else {{ b }}\n}}\n\n\
             fn step{i}(n: u64) -> u64 {{\n    let b = make{i}(n)\n    mix{i}(size{i}(b), tag{i}(b))\n}}\n\n\
             fn unit{i}(n: u64) -> u64 {{\n    pick{i}(step{i}(n), step{i}(n + 1u64))\n}}\n\n"
        )
        .unwrap();
    }
    // The root reaches the units through groups of [`GROUP`], so no one body
    // holds a value per unit (a D body's frame is bounded, W2).
    for g in 0..units.div_ceil(GROUP) {
        writeln!(s, "fn group{g}(n: u64) -> u64 {{\n    let mut acc = n").unwrap();
        for i in g * GROUP..units.min((g + 1) * GROUP) {
            writeln!(s, "    acc = acc ^ unit{i}(acc)").unwrap();
        }
        s.push_str("    acc\n}\n\n");
    }
    s.push_str("pub fn run(n: u64) -> u64 {\n    let mut acc = n\n");
    for g in 0..units.div_ceil(GROUP) {
        writeln!(s, "    acc = acc ^ group{g}(acc)").unwrap();
    }
    s.push_str("    acc\n}\n");
    s
}

/// The process's peak resident set so far, in KiB: its growth over a D-path
/// lowering is what the lowering's workers held at once (P3).
fn peak_kb() -> i64 {
    // SAFETY: getrusage fills the record it is given.
    let usage = unsafe {
        let mut usage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_SELF, &mut usage);
        usage
    };
    // `ru_maxrss` is KiB on Linux and bytes on macOS.
    match hirsel_core_driver::host::HOST_TARGET.os() {
        hirsel_core_layout::Os::Linux => usage.ru_maxrss,
        hirsel_core_layout::Os::Macos | hirsel_core_layout::Os::Ios => usage.ru_maxrss >> 10,
    }
}

/// `scale UNITS` builds through the C path; `scale-dform UNITS` builds the
/// same closed module through the V2 D path (`link_dform`).
pub fn measure(
    checkout: &Path,
    kit: &ComputeKit,
    units: usize,
    dform: bool,
) -> Result<(), Box<dyn Error>> {
    let temp = tempfile::tempdir()?;
    let file = temp.path().join("scale.hirsel");
    let package = PackageId::v1("scale");
    let root = DefPath::from_full("scale@1/scale/run").unwrap();
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    println!(
        "scale units={units} functions={} droppable_types={units}",
        8 * units + units.div_ceil(GROUP) + 1
    );
    // The objects of the cold build, which the edited build reuses (P7).
    let cache = std::sync::Mutex::default();
    let dform_build = hirsel_core_driver::compute::DformBuild {
        cache: Some(&cache),
        ..hirsel_core_driver::compute::DformBuild::new()
    };
    for (build, edited) in [("cold", false), ("p7-edit", true)] {
        let text = source(units, edited);
        fs::write(&file, &text)?;
        let mut request =
            CheckRequest::libraries(&checkout.join("core"), &temp.path().join("store"))?;
        request.inputs.packages.push(PackageManifest {
            namespace: None,
            package: package.clone(),
            dependencies: vec![hirsel_core_driver::package("core")],
            sources: vec![ModuleSource {
                package_path: None,
                file: file.clone(),
                modules: vec!["scale".into()],
                signatures: false,
                foreign: None,
                captured: None,
            }],
            toolchain: false,
        });
        let mut meter = Meter::new(false);
        let started = Instant::now();
        let wasm = if dform {
            let (_, module) = driver.compute_module(
                request,
                &package,
                std::slice::from_ref(&root),
                PROFILE,
                &mut meter,
            )?;
            let closed = started.elapsed().as_secs_f64();
            let closed_kb = peak_kb();
            let linked = hirsel_core_driver::compute::link_dform(
                &module,
                &[hirsel_core_ir::Identity::plain(root.clone())],
                kit,
                PROFILE,
                &dform_build,
            )?;
            println!(
                "scale build={build} closed_s={closed:.2} lowered_s={:.2} workers={} objects={} compiled={} peak_closed_kb={closed_kb} peak_lowered_kb={}",
                started.elapsed().as_secs_f64() - closed,
                dform_build.workers,
                linked.keys.len(),
                linked.compiled,
                peak_kb(),
            );
            linked.wasm
        } else {
            driver
                .compile_compute(
                    request,
                    &package,
                    std::slice::from_ref(&root),
                    kit,
                    PROFILE,
                    &mut meter,
                )?
                .1
        };
        println!(
            "scale build={build} source_bytes={} wasm_bytes={} wasm_hash={} wall_s={:.2}",
            text.len(),
            wasm.len(),
            hirsel_core_ids::ContentHash::of_parts("scale.wasm", [&wasm[..]]),
            started.elapsed().as_secs_f64()
        );
    }
    Ok(())
}
