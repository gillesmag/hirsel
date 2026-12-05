//! G3's #18-scale fixture and its measurement driver (spec V2 §15, lane L4).
//!
//! `wasm_compute CHECKOUT KIT scale UNITS` generates one package of `UNITS`
//! units. Each unit has eight functions and one droppable type, a record that
//! owns a `List`. One root reaches every unit. The driver compiles the package
//! through the compute pipeline twice: once cold, then again after one function
//! body changes (P7). It prints the size and wall time of each build. Measure
//! the peak RSS with `/usr/bin/time -f %M` around it, which takes the largest
//! process of the tree: the driver or the kit's clang and wasm-ld.
//! Full scale is 1,000 units: 8,001 functions and 1,000 droppable types.
use hirsel_core_driver::{
    CheckRequest, Driver, Meter,
    compute::{ComputeKit, ComputeProfile},
};
use hirsel_core_ids::{DefPath, PackageId};
use hirsel_core_resolve::{ModuleSource, PackageManifest};
use std::{error::Error, fmt::Write as _, fs, path::Path, time::Instant};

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
    s.push_str("pub fn run(n: u64) -> u64 {\n    let mut acc = n\n");
    for i in 0..units {
        writeln!(s, "    acc = acc ^ unit{i}(acc)").unwrap();
    }
    s.push_str("    acc\n}\n");
    s
}

pub fn measure(checkout: &Path, kit: &ComputeKit, units: usize) -> Result<(), Box<dyn Error>> {
    let temp = tempfile::tempdir()?;
    let file = temp.path().join("scale.hirsel");
    let package = PackageId::v1("scale");
    let root = DefPath::from_full("scale@1/scale/run").unwrap();
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    println!(
        "scale units={units} functions={} droppable_types={units}",
        8 * units + 1
    );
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
        let (_, wasm) = driver.compile_compute(
            request,
            &package,
            std::slice::from_ref(&root),
            kit,
            PROFILE,
            &mut meter,
        )?;
        println!(
            "scale build={build} source_bytes={} wasm_bytes={} wall_s={:.2}",
            text.len(),
            wasm.len(),
            started.elapsed().as_secs_f64()
        );
    }
    Ok(())
}
