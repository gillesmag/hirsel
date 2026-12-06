use super::{ComputeKit, Error, PROFILE, Raw};
use hirsel_core_ir::{Identity, text, wf};
use std::fmt::Write;

/// These generated ops also cover minimum/maximumNumber, which source std
/// expresses by branching. The result passes through memory before observation.
pub(super) fn check(kit: &ComputeKit) -> Result<(), Box<dyn Error>> {
    let mut text = String::from("core v1\n");
    let ops = ["min", "max", "min_number", "max_number"];
    for (n, (width, op)) in [32, 64]
        .into_iter()
        .flat_map(|w| ops.map(|op| (w, op)))
        .enumerate()
    {
        writeln!(
            text,
            "sig g{n} = (f{width}, f{width}) -> (u{width})
inst n{n} = fixture@1/minmax/{op}{width} [] []
fn f{n} = n{n} g{n} {{
 slot s0 = f{width}
 addr a0 = s0 : f{width}
b0(v0: f{width}, v1: f{width}):
 v2: f{width} = {op} v0, v1
 live s0
 address a0
 store a0, v2
 v3: f{width} = read a0
 v4: u{width} = reinterpret v3
 dead s0
 return v4
}}"
        )?;
    }
    let module = text::parse(&text).map_err(|e| format!("{e:?}"))?;
    wf::module(&module).map_err(|e| format!("{e:?}"))?;
    let roots: Vec<Identity> = module
        .functions
        .iter()
        .map(|f| module.identity(f.instance))
        .collect();
    let bytes = hirsel_core_driver::compute::link_module(&module, &roots, kit, PROFILE)?;
    let mut raw = Raw::new(&bytes)?;
    let mut calls = 0;
    for (i, (quiet, signaling, nan, neg_zero, inf)) in [
        (0xffc00012, 0x7f800001, 0x7fc00000, 0x80000000, 0x7f800000),
        (
            0xfff8000000000012,
            0x7ff0000000000001,
            0x7ff8000000000000,
            0x8000000000000000,
            0x7ff0000000000000,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        for (l, r, expect) in [
            (0, neg_zero, [neg_zero, 0, neg_zero, 0]),
            (quiet, neg_zero, [nan, nan, neg_zero, neg_zero]),
            (signaling, 1, [nan, nan, 1, 1]),
            (quiet, signaling, [nan; 4]),
            (1, inf, [1, inf, 1, inf]),
        ] {
            for args in [[l, r], [r, l]] {
                for (op, word) in expect.into_iter().enumerate() {
                    assert_eq!(
                        raw.invoke(4 * i + op, &args, 0, 8)?,
                        (0, word),
                        "{} {args:x?}",
                        ops[op]
                    );
                    calls += 1;
                }
            }
        }
    }
    println!(
        "{calls} generated min/max Wasmtime calls passed in {} bytes",
        bytes.len()
    );
    negative_links(kit)?;
    Ok(())
}

fn negative_links(kit: &ComputeKit) -> Result<(), Box<dyn Error>> {
    let source = "core v1
sig g0 = (f64, f64, f64) -> (f64)
inst n0 = fixture@1/link/fused [] []
fn f0 = n0 g0 {
b0(v0: f64, v1: f64, v2: f64):
 v3: f64 = mul_add v0, v1, v2
 return v3
}
";
    let module = text::parse(source).map_err(|e| format!("{e:?}"))?;
    wf::module(&module).map_err(|e| format!("{e:?}"))?;
    let roots = [module.identity(module.functions[0].instance)];
    let dir = tempfile::tempdir()?;
    let compute = dir.path().join("compute");
    let source_prefix = kit.directory().parent().expect("installed compute prefix");
    std::fs::create_dir(&compute)?;
    for family in ["bin", "include", "lib"] {
        let source = kit.directory().join(family);
        if source.is_dir() {
            std::fs::create_dir(compute.join(family))?;
            for entry in std::fs::read_dir(source)? {
                let entry = entry?;
                std::fs::copy(entry.path(), compute.join(family).join(entry.file_name()))?;
            }
        }
    }
    for path in std::iter::once("bin/ld.lld").chain(hirsel_host_tools::INSTALLED_LINKER_LIBRARY) {
        let destination = dir.path().join(path);
        std::fs::create_dir_all(destination.parent().unwrap())?;
        std::fs::copy(source_prefix.join(path), destination)?;
    }
    std::fs::copy(
        kit.directory().join("compute-rt.json"),
        compute.join("compute-rt.json"),
    )?;
    // An empty ar archive lets the true linker diagnose a reached, absent symbol.
    std::fs::write(compute.join("compute-c-rt.a"), b"!<arch>\n")?;
    let broken = ComputeKit::open(&compute)?;
    let link =
        |k: &ComputeKit| hirsel_core_driver::compute::link_module(&module, &roots, k, PROFILE);
    let error = link(&broken)
        .expect_err("linked a missing FMA runtime")
        .to_string();
    assert!(error.contains("undefined symbol: fma"), "{error}");
    let clang = compute.join("bin/clang");
    std::fs::remove_file(&clang)?;
    std::os::unix::fs::symlink(kit.directory().join("bin/clang"), &clang)?;
    let error = link(&broken)
        .expect_err("compiled with a frontend outside the kit")
        .to_string();
    assert!(error.contains("escapes the target kit"), "{error}");
    println!("external compiler and unresolved fma both refused");
    Ok(())
}

pub(super) fn status(kit: &ComputeKit) -> Result<(), Box<dyn Error>> {
    use hirsel_core_ir::FuncId;

    let fixture = include_str!("../../src/compute/raw/emit/tests/status.core");
    let mut module = text::parse(fixture).map_err(|e| format!("{e:?}"))?;
    let entries = [FuncId(3), FuncId(4), FuncId(5), FuncId(9)];
    let roots = entries.map(|f| module.identity(module.functions[f.index()].instance));
    for f in [6, 7, 8] {
        module.functions[f].body = None;
    }
    let bytes = hirsel_core_driver::compute::link_module(&module, &roots, kit, PROFILE)?;
    let mut raw = Raw::new(&bytes)?;
    assert_eq!(raw.invoke(0, &[3, 5], 0, 8)?, (0, 1));
    assert_eq!(raw.invoke(0, &[5, 3], 0, 8)?, (0, 0));
    assert_eq!(raw.invoke(1, &[8, 2], 0, 8)?, (0, 4));
    assert_eq!(raw.invoke(1, &[8, 0], 0, 8)?, (1, 2));
    assert_eq!(raw.invoke(2, &[3, 5], 0, 8)?, (0, 1));
    assert_eq!(raw.invoke(3, &[5, 3], 0, 8)?, (0, 0));
    println!(
        "6 closed call status probes passed in {} Wasm bytes",
        bytes.len()
    );
    Ok(())
}
