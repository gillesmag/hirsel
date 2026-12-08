//! Run the freestanding FW corpus with the pinned compute kit and raw Wasmtime.
#[path = "wasm_compute/bounds.rs"]
mod bounds;
#[path = "wasm_compute/digests.rs"]
mod digests;
#[path = "wasm_compute/instance.rs"]
mod instance;
#[path = "wasm_compute/matrix.rs"]
mod matrix;
#[path = "wasm_compute/numeric.rs"]
mod numeric;
#[path = "wasm_compute/scale.rs"]
mod scale;
#[path = "wasm_compute/simd.rs"]
mod simd;
#[path = "wasm_compute/steps.rs"]
mod steps;
use hirsel_core_contained::wasmtime::{Config, Engine};
use hirsel_core_driver::{
    CheckRequest, Driver, Meter,
    compute::{ComputeKit, ComputeProfile},
};
use hirsel_core_ids::DefPath;
use instance::Raw;
use std::{error::Error, net::IpAddr, path::Path};
hirsel_guard::install!();

mod net_cases {
    use AddressClass::*;
    use hirsel_core_net::AddressClass;
    include!("../../hirsel-core-net/src/class/cases.rs");
}

/// Link a closed module behind the words boundary on the release build.
fn link(
    module: &hirsel_core_ir::Module,
    roots: &[hirsel_core_ir::Identity],
    kit: &ComputeKit,
    profile: ComputeProfile,
) -> Result<Vec<u8>, Box<dyn Error>> {
    let build = hirsel_core_driver::compute::module_build(hirsel_compiler_id::IDENTITY.0);
    Ok(hirsel_core_driver::compute::link_module(module, roots, kit, profile, &build)?.wasm)
}

const PROFILE: ComputeProfile = ComputeProfile {
    memory_pages: 4,
    stack_bytes: 16 * 1024,
    cleanup_bytes: 4096,
};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let ([checkout, kit], selector) = args.split_at(args.len().min(2)) else {
        return Err("expected CHECKOUT COMPUTE_KIT [abi|digests]".into());
    };
    let checkout = Path::new(checkout).canonicalize()?;
    let kit = ComputeKit::open(Path::new(kit))?;
    if let [mode, native] = selector
        && mode == "abi"
    {
        return abi(&checkout, &kit, Path::new(native));
    }
    if let [mode, artifact, fixtures] = selector
        && mode == "matrix"
    {
        return matrix::check(&checkout, Path::new(artifact), Path::new(fixtures));
    }
    if let [mode, output] = selector
        && mode == "payer-scopes"
    {
        return matrix::payer_scopes(&checkout, &kit, Path::new(output));
    }
    if selector == ["status"] {
        return exercise(&checkout, &kit, "status", &STATUS_ROOTS);
    }
    if let [mode, units] = selector
        && mode == "scale"
    {
        let units = units.to_str().ok_or("UNITS")?.parse()?;
        return scale::measure(&checkout, &kit, units);
    }
    if let [mode, fixture] = selector
        && mode == "simd"
    {
        return simd::integer_fixture(&checkout, &kit, fixture.to_str().ok_or("FIXTURE")?);
    }
    if selector == ["simd"] {
        return simd::check(&checkout, &kit);
    }
    if selector == ["bounds"] {
        return bounds::check(&kit);
    }
    if selector == ["steps"] {
        return steps::check(&kit);
    }
    if selector == ["digests"] {
        return digests::check(&checkout, &kit);
    }
    if selector == ["matrix-eval"] {
        return matrix::eval(
            &checkout.join("core"),
            "hirsel.ai/wasm_laws@1/matrix_law/common",
            22,
        );
    }
    if let [mode, libraries] = selector
        && mode == "matrix-doc-eval"
    {
        return matrix::eval(
            Path::new(libraries),
            "hirsel.ai/wasm_laws@1/docs/common_frames",
            7,
        );
    }
    if !selector.is_empty() {
        return Err(
            "expected abi NATIVE_FINGERPRINT_EXECUTABLE, simd [FIXTURE], bounds, steps, digests, matrix-eval, matrix-doc-eval LIBRARIES, status, scale UNITS, matrix ARTIFACT FIXTURES, or payer-scopes OUTPUT"
                .into(),
        );
    }
    let groups: &[(&str, &[&str])] = &[
        ("numeric and layout", ROOTS),
        (
            "budgets",
            &[
                "bounded_steps",
                "bounded_bytes",
                "allocate_twice",
                "zst_length",
                "checked_index",
                "isolated_index",
                "step_isolate",
                "cleanup_failure",
                "reserve",
                "cycle_allocations",
                "returned_payer",
                "fill_last",
                "hold_blocks",
                "retag_blocks",
                "scattered_fit",
                "spin",
            ],
        ),
        ("status", &STATUS_ROOTS),
        ("captured closure", &["captured"]),
        ("box and bitset", &["cell_box", "bitset_partner"]),
    ];
    let mut failures = Vec::new();
    for &(group, names) in groups {
        match exercise(&checkout, &kit, group, names) {
            Ok(()) => {}
            Err(error) => failures.push(format!("{group}: {error}")),
        }
    }
    if let Err(e) = simd::check(&checkout, &kit) {
        failures.push(format!("SIMD: {e}"));
    }
    if let Err(e) = numeric::check(&kit) {
        failures.push(format!("generated min/max: {e}"));
    }
    if let Err(e) = bounds::check(&kit) {
        failures.push(format!("bounds runs: {e}"));
    }
    if let Err(e) = steps::check(&kit) {
        failures.push(format!("step budgets: {e}"));
    }
    if let Err(e) = digests::check(&checkout, &kit) {
        failures.push(format!("digests: {e}"));
    }
    if !failures.is_empty() {
        return Err(failures.join("\n").into());
    }
    Ok(())
}

fn abi(checkout: &Path, kit: &ComputeKit, native: &Path) -> Result<(), Box<dyn Error>> {
    let temp = tempfile::tempdir()?;
    let libraries = checkout.join("core");
    let corpus = libraries.join("programs/wasm_laws");
    let mut request = CheckRequest::program(&corpus, &libraries, &temp.path().join("app"))?;
    request.entry = None;
    let roots = [
        "empty",
        "steps",
        "capacity",
        "cleanup",
        "memory",
        "codec",
        "echo",
        "nested",
        "bytes",
        "fingerprint",
    ]
    .iter()
    .enumerate()
    .map(|(id, name)| {
        DefPath::from_full(&format!("hirsel.ai/wasm_laws@1/compute/abi{id}_{name}")).unwrap()
    })
    .chain(
        [
            "m0_open",
            "m1_restore",
            "m2_push",
            "m3_take",
            "m4_snapshot",
            "m5_sum",
            "m6_fail",
        ]
        .map(|name| DefPath::from_full(&format!("hirsel.ai/wasm_laws@1/compute/{name}")).unwrap()),
    )
    .collect::<Vec<_>>();
    let state = DefPath::from_full("hirsel.ai/wasm_laws@1/compute/Tally").unwrap();
    let (_, bytes) = Driver::new(hirsel_compiler_id::IDENTITY).compile_compute_abi(
        request,
        &roots[0].0.package,
        &roots,
        Some(&state),
        kit,
        ComputeProfile {
            memory_pages: 32,
            ..PROFILE
        },
        hirsel_core_ids::CodegenProfile::Speed,
        128 * 1024,
        &mut Meter::new(false),
    )?;
    let artifact = temp.path().join("compute.wasm");
    println!("linked compute ABI v2 artifact ({} bytes)", bytes.len());
    std::fs::write(&artifact, bytes)?;
    let script = checkout.join("crates/hirsel-core-driver/examples/wasm_compute/abi.mjs");
    if !std::process::Command::new("node")
        .arg(script)
        .arg(artifact)
        .arg(native.canonicalize()?)
        .status()?
        .success()
    {
        return Err("compute ABI v2 Node law failed".into());
    }
    Ok(())
}

const STATUS_ROOTS: [&str; 2] = ["allocate_twice", "ordered_noalloc_cleanup"];

const ROOTS: &[&str] = &[
    "fused32",
    "fused64",
    "separate32",
    "separate64",
    "address_class",
    "quotient",
    "remainder",
    "recurse",
    "revision_length",
    "mixed",
    "max32",
    "min32",
    "max64",
    "min64",
    "narrow",
    "to_i32",
    "absent_leaf_drop",
];

fn exercise(
    checkout: &Path,
    kit: &ComputeKit,
    group: &str,
    names: &[&str],
) -> Result<(), Box<dyn Error>> {
    let libraries = checkout.join("core");
    let corpus = libraries.join("programs/wasm_laws");
    let temp = tempfile::tempdir()?;
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    let mut meter = Meter::new(false);
    let mut request = CheckRequest::program(&corpus, &libraries, &temp.path().join("app"))?;
    let roots = names
        .iter()
        .map(|name| DefPath::from_full(&format!("hirsel.ai/wasm_laws@1/compute/{name}")).unwrap())
        .collect::<Vec<_>>();
    let pkg = roots[0].0.package.clone();
    request.entry = None;
    let profile = if group == "box and bitset" {
        ComputeProfile {
            memory_pages: 32,
            stack_bytes: 64 * 1024,
            cleanup_bytes: 8 * 1024,
        }
    } else {
        PROFILE
    };
    let (_, module) = driver.compute_module(request.clone(), &pkg, &roots, profile, &mut meter)?;
    let site_table = instance::Sites::new(&module);
    let (desc, bytes) = driver.compile_compute(request, &pkg, &roots, kit, profile, &mut meter)?;
    let mut raw = Raw::new(&bytes)?;
    let mut calls = 0;
    let mut run = |name: &str,
                   args: &[u64],
                   steps: u64,
                   expected: (u32, u64)|
     -> Result<(), Box<dyn Error>> {
        let id = desc
            .exports
            .iter()
            .position(|e| e.definition.0.name == name)
            .unwrap();
        let actual = raw.invoke(id, args, 65536, steps)?;
        assert_eq!(actual, expected, "{name} {args:x?}");
        if actual.0 == 1 {
            assert_ne!(raw.word(1)?, 0, "{name} has no failure site");
        }
        calls += 1;
        Ok(())
    };
    match group {
        "numeric and layout" => {
            for &(text, class, _) in net_cases::CASES {
                let (family, hi, lo) = match text.parse::<IpAddr>()? {
                    IpAddr::V4(ip) => (0, 0, u64::from(u32::from(ip))),
                    IpAddr::V6(ip) => {
                        let address = u128::from(ip);
                        (1, (address >> 64) as u64, address as u64)
                    }
                };
                run(
                    "address_class",
                    &[family, hi, lo, 1],
                    100,
                    (0, class as u64),
                )?;
                run("address_class", &[family, hi, lo, 0], 100, (0, 17))?;
            }
            let f32 = [0x3f800001, 0x3f7ffffe, 0xbf800000];
            let f64 = [0x3ff0000000000001, 0x3feffffffffffffe, 0xbff0000000000000];
            run("fused32", &f32, 100, (0, 0xa8800000))?;
            run("separate32", &f32, 100, (0, 0))?;
            run("fused64", &f64, 100, (0, 0xb970000000000000))?;
            run("separate64", &f64, 100, (0, 0))?;
            for (fused, separate, inf, qnan, canonical) in [
                ("fused32", "separate32", 0x7f800000, 0xffc00012, 0x7fc00000),
                (
                    "fused64",
                    "separate64",
                    0x7ff0000000000000,
                    0xfff8000000000012,
                    0x7ff8000000000000,
                ),
            ] {
                run(fused, &[inf, 0, 0], 100, (0, canonical))?;
                run(separate, &[qnan, 0, 0], 100, (0, canonical))?;
            }
            run("quotient", &[8, 2], 100, (0, 4))?;
            run("quotient", &[8, 0], 100, (1, 2))?;
            run("quotient", &[8, 2], 100, (0, 4))?;
            run("quotient", &[1 << 63, u64::MAX], 100, (1, 0))?;
            run("remainder", &[1 << 63, u64::MAX], 100, (0, 0))?;
            run("recurse", &[5], 100, (0, 5))?;
            run("recurse", &[100000], 3, (1, 7))?;
            run("recurse", &[100000], u64::MAX, (1, 8))?;
            run("recurse", &[5], 100, (0, 5))?;
            run("revision_length", &[1], 100, (0, 33))?;
            run("mixed", &[1000, 0], 100, (0, 1538))?;
            run("mixed", &[1000, 1], 100, (0, 1528))?;
            // 40 + one name + one hand, after dropping a value whose type names
            // a socket and a clock.
            run("absent_leaf_drop", &[40], 100, (0, 42))?;
            for (min, max, qnan, snan, canonical, minus_zero, inf) in [
                (
                    "min32", "max32", 0xffc00012, 0x7f800001, 0x7fc00000, 0x80000000, 0x7f800000,
                ),
                (
                    "min64",
                    "max64",
                    0xfff8000000000012,
                    0x7ff0000000000001,
                    0x7ff8000000000000,
                    0x8000000000000000,
                    0x7ff0000000000000,
                ),
            ] {
                for (a, b, lo, hi) in [
                    (0, minus_zero, minus_zero, 0),
                    (qnan, minus_zero, minus_zero, minus_zero),
                    (snan, 1, 1, 1),
                    (qnan, snan, canonical, canonical),
                    (1, inf, 1, inf),
                ] {
                    for args in [[a, b], [b, a]] {
                        run(min, &args, 100, (0, lo))?;
                        run(max, &args, 100, (0, hi))?;
                    }
                }
            }
            for (wide, narrow) in [
                (0x3ff0000010000000, 0x3f800000),
                (0x3ff0000030000000, 0x3f800002),
                (0x36a0000000000000, 1),
                (0xfff0000000000001, 0x7fc00000),
            ] {
                run("narrow", &[wide], 100, (0, narrow))?;
            }
            for (wide, integer) in [
                (0x41dfffffffc00000, 2147483647),
                (0xc1e0000000000000, 0xffffffff80000000),
                (0x41e0000000000000, 2147483649),
                (0x7ff0000000000000, 2147483649),
                (0x7ff0000000000001, 2147483648),
            ] {
                run("to_i32", &[wide], 100, (0, integer))?;
            }
        }
        "budgets" => {
            run("bounded_steps", &[0], 100, (0, 99))?;
            run("bounded_steps", &[80], 100, (0, 2))?;
            run("bounded_steps", &[u64::MAX], 100, (0, 99))?;
            run("bounded_bytes", &[32, 8], 100, (0, 8))?;
            run("bounded_bytes", &[31, 8], 100, (1, 6))?;
            run("bounded_bytes", &[65537, 8], 100, (0, 65536))?;
            run("allocate_twice", &[16384], 100, (0, 32768))?;
            run("allocate_twice", &[16385], 100, (1, 6))?;
            run("zst_length", &[0x1_0000_0001], u64::MAX, (0, 0x1_0000_0001))?;
            run("checked_index", &[0], 100, (0, 37))?;
            run("checked_index", &[2], 100, (1, 1))?;
            run("checked_index", &[0], 100, (0, 37))?;
            run("isolated_index", &[0], 100, (0, 37))?;
            run("isolated_index", &[2], 100, (0, 17))?;
            run("isolated_index", &[0], 100, (0, 37))?;
            for (budget, value) in [(0, 0), (2, 2), (80, 37)] {
                run("step_isolate", &[budget], 100, (0, value))?;
            }
            for (room, expected) in [(32, (0, 24)), (31, (1, 6)), (64, (0, 24)), (65, (0, 64))] {
                run("returned_payer", &[room], 100, expected)?;
            }
            run("reserve", &[4], 100, (0, 4))?;
            run("reserve", &[16385], 100, (0, 65536))?;
            run(
                "cycle_allocations",
                &[2000],
                u64::MAX,
                (0, 2000 * 12288 + 16384),
            )?;
            run("fill_last", &[8192], 4, (0, 37))?;
            // An allocation costs a bounded amount whatever the live blocks, so
            // twice the blocks take about twice the fuel. A walk over every
            // block on each allocation takes about four times.
            let fuel_engine = Engine::new(Config::new().consume_fuel(true))?;
            let mut fueled = Raw::with_engine(&bytes, &fuel_engine)?;
            let hold = desc
                .exports
                .iter()
                .position(|e| e.definition.0.name == "hold_blocks")
                .unwrap();
            let mut fuel = |n: u64| -> Result<u64, Box<dyn Error>> {
                let before = fueled.fuel()?;
                assert_eq!(fueled.invoke(hold, &[n], u64::MAX, u64::MAX)?, (0, n));
                Ok(before - fueled.fuel()?)
            };
            let (single, double) = (fuel(1000)?, fuel(2000)?);
            println!("hold_blocks fuel: 1000 blocks {single}, 2000 blocks {double}");
            assert!(
                double * 4 < single * 9,
                "allocation cost grows with the live blocks: {single} then {double}"
            );
            // A free block that fits is found even behind a list head that
            // does not. `fill` is the most the rest of memory holds, so the
            // last request has exactly one block to land in.
            let scattered = desc
                .exports
                .iter()
                .position(|e| e.definition.0.name == "scattered_fit")
                .unwrap();
            // A stop retires the instance, so each probe gets its own.
            let scattered_fit = |fill: u64, last: u64| {
                Raw::new(&bytes)?.invoke(scattered, &[fill, last], u64::MAX, u64::MAX)
            };
            let (mut fits, mut refused) = (0u64, 256 * 1024);
            while refused - fits > 1 {
                let fill = (fits + refused) / 2;
                match scattered_fit(fill, 0)? {
                    (0, total) => {
                        assert_eq!(total, 48 + fill);
                        fits = fill;
                    }
                    _ => refused = fill,
                }
            }
            assert_eq!(
                scattered_fit(fits, 1000)?,
                (0, 48 + fits + 1000),
                "a fitting free block behind its list head was not found"
            );
            // Leaving a byte bound hands its blocks to the parent at a cost
            // that does not depend on the live blocks: the extra fuel of 100
            // escaping bounds stays flat when the live blocks double. A walk
            // over every block at each exit doubles it.
            let retag = desc
                .exports
                .iter()
                .position(|e| e.definition.0.name == "retag_blocks")
                .unwrap();
            let mut fuel = |n: u64, scopes: u64| -> Result<u64, Box<dyn Error>> {
                let before = fueled.fuel()?;
                let result = fueled.invoke(retag, &[n, scopes], u64::MAX, u64::MAX)?;
                assert_eq!(result, (0, n + scopes));
                Ok(before - fueled.fuel()?)
            };
            let single = fuel(800, 100)? - fuel(800, 0)?;
            let double = fuel(1600, 100)? - fuel(1600, 0)?;
            println!("retag_blocks exit fuel: 800 live {single}, 1600 live {double}");
            assert!(
                double * 4 < single * 5,
                "leaving a byte bound costs more with more live blocks: {single} then {double}"
            );
            run("fill_last", &[8192], 3, (1, 7))?;
            run("spin", &[0], 3, (0, 42))?;
            run("spin", &[1], 3, (1, 7))?;
            run("spin", &[0], 3, (0, 42))?;
            run("cleanup_failure", &[0, 1], 100, (0, 38))?;
            run("cleanup_failure", &[0, 0], 100, (1, 2))?;
            run("cleanup_failure", &[2, 0], 100, (1, 1))?;
            let id = |name| {
                desc.exports
                    .iter()
                    .position(|e| e.definition.0.name == name)
                    .unwrap()
            };
            let sites = raw.cause_sites(&[1, 2])?;
            let text = std::fs::read_to_string(corpus.join("compute.hirsel"))?;
            for (word, declaration, expression, name) in [
                (
                    sites[0],
                    "pub fn checked_index",
                    "values[i]",
                    "checked_index",
                ),
                (
                    sites[1],
                    "resource type OnDrop",
                    "7u64 / r.divisor",
                    "OnDrop",
                ),
            ] {
                let (path, at) = site_table.get(word);
                assert_eq!(*path, format!("hirsel.ai/wasm_laws@1/compute/{name}"));
                let offset = text
                    .split_once(declaration)
                    .unwrap()
                    .1
                    .find(expression)
                    .unwrap()
                    + declaration.len();
                assert_eq!(*at as usize, offset);
            }
            assert_eq!(raw.invoke(id("spin"), &[1], 65536, 3)?, (1, 7));
            assert_eq!(raw.word(2)?, 3);
            calls += 1;
            assert_eq!(
                raw.invoke(id("cleanup_failure"), &[0, 1], 65536, 100)?,
                (0, 38)
            );
            assert_eq!(
                raw.invoke(id("bounded_bytes"), &[31, 8], 65536, 100)?,
                (1, 6)
            );
            assert_eq!((raw.word(2)?, raw.word(3)?), (32, 31));
            let alloc = id("allocate_twice");
            for i in 0..2000 {
                let count = 8192 + 8192 * (i % 2);
                assert_eq!(raw.invoke(alloc, &[count], 65536, 100)?, (0, 2 * count));
            }
            assert_eq!(raw.invoke(alloc, &[65536], u64::MAX, 100)?.0, 2);
            assert_eq!(raw.invoke(alloc, &[1], u64::MAX, 100)?.0, 2);
            assert_eq!(
                Raw::new(&bytes)?.invoke(alloc, &[1], u64::MAX, 100)?,
                (0, 2)
            );
            calls += 2005;
        }
        "status" => {
            run("allocate_twice", &[16384], 100, (0, 32768))?;
            run("allocate_twice", &[16385], 100, (1, 6))?;
            run("ordered_noalloc_cleanup", &[1, 0], 100, (0, 59))?;
            run("ordered_noalloc_cleanup", &[0, 0], 100, (1, 2))?;
            run("ordered_noalloc_cleanup", &[1, 1], 100, (1, 1))?;
            let ordered = desc
                .exports
                .iter()
                .position(|e| e.definition.0.name == "ordered_noalloc_cleanup")
                .unwrap();
            // FAIL-8 drops a whole record in reverse declaration order.
            assert_eq!(raw.invoke(ordered, &[0, 1], 65536, 100)?, (1, 1));
            let sites = raw.cause_sites(&[1, 2])?;
            assert_eq!(
                sites
                    .iter()
                    .map(|&w| site_table.get(w).0.as_str())
                    .collect::<Vec<_>>(),
                [
                    "hirsel.ai/wasm_laws@1/compute/IndexedDrop",
                    "hirsel.ai/wasm_laws@1/compute/OnDrop"
                ]
            );
            calls += 1;
        }
        "captured closure" => run("captured", &[5], 100, (0, 12))?,
        "box and bitset" => {
            run("cell_box", &[41, 200], u64::MAX, (0, 42))?;
            run("bitset_partner", &[0], u64::MAX, (0, 1))?;
            run("bitset_partner", &[1], u64::MAX, (1, 4))?;
        }
        _ => unreachable!(),
    }
    println!(
        "{group}: {calls} Wasmtime invocations passed in {} module bytes",
        bytes.len()
    );
    Ok(())
}
