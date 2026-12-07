use super::{ComputeKit, Error, PROFILE, Raw, link};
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
    let bytes = link(&module, &roots, kit, PROFILE)?;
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
    for path in std::iter::once("bin/ld.lld").chain(hirsel_host_tools::INSTALLED_LINKER_LIBRARY) {
        let destination = dir.path().join(path);
        std::fs::create_dir_all(destination.parent().unwrap())?;
        std::fs::copy(source_prefix.join(path), destination)?;
    }
    std::fs::copy(
        kit.directory().join("compute-rt.json"),
        compute.join("compute-rt.json"),
    )?;
    // Drop `float.o` (and the symbol index) from `compute-rt.a` so `runtime.o`
    // supplies the `hc_*` ABI exports while `ld.lld` diagnoses the absent `fma`.
    let archive = std::fs::read(kit.directory().join("compute-rt.a"))?;
    std::fs::write(
        compute.join("compute-rt.a"),
        archive_without(&archive, "float.o")?,
    )?;
    let broken = ComputeKit::open(&compute)?;
    let error = link(&module, &roots, &broken, PROFILE)
        .expect_err("linked a missing FMA runtime")
        .to_string();
    assert!(error.contains("undefined symbol: fma"), "{error}");
    println!("unresolved fma refused");
    Ok(())
}

/// Copies a standard `ar` archive without `drop_member` and without its symbol
/// index, so `ld.lld` scans the remaining members directly.
fn archive_without(data: &[u8], drop_member: &str) -> Result<Vec<u8>, Box<dyn Error>> {
    const MAGIC: &[u8] = b"!<arch>\n";
    if !data.starts_with(MAGIC) {
        return Err("compute-rt.a: not an ar archive".into());
    }
    let mut out = MAGIC.to_vec();
    let mut at = MAGIC.len();
    let mut removed = false;
    while at < data.len() {
        let header = data.get(at..at + 60).ok_or("truncated archive header")?;
        let name = std::str::from_utf8(&header[..16])?
            .trim()
            .trim_end_matches('/');
        let size: usize = std::str::from_utf8(&header[48..58])?.trim().parse()?;
        let end = at + 60 + size + (size & 1);
        let entry = data.get(at..end).ok_or("truncated archive member")?;
        if name == drop_member {
            removed = true;
        } else if !name.is_empty() {
            out.extend_from_slice(entry);
        }
        at = end;
    }
    if !removed {
        return Err(format!("compute-rt.a has no {drop_member} member").into());
    }
    Ok(out)
}
