//! Replay the native backends' SEM-11 fixtures through compute admission and Wasmtime.
use super::{
    CheckRequest, ComputeKit, ComputeProfile, DefPath, Driver, Error, Meter, PROFILE, Path, Raw,
};
use hirsel_core_driver::prelude::*;
use hirsel_core_ir::{text, wf};
use std::{collections::BTreeSet, fmt::Write, fs};

#[path = "../../../hirsel-core-program-tests/src/float_simd/replay/corpus.rs"]
mod corpus;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn compile(
    libraries: &Path,
    kit: &ComputeKit,
    source: &str,
    names: &BTreeSet<String>,
) -> Result<(Raw, Vec<String>)> {
    let temp = tempfile::tempdir()?;
    let app = temp.path().join("app");
    fs::create_dir(&app)?;
    fs::write(app.join("main.hirsel"), source)?;
    let mut request = CheckRequest::program(&app, libraries, &temp.path().join("store"))?;
    request.entry = None;
    let roots: Vec<_> = names
        .iter()
        .map(|name| DefPath::from_full(&format!("local/app@1/main/{name}")).unwrap())
        .collect();
    let (descriptor, wasm) = Driver::new(hirsel_compiler_id::IDENTITY).compile_compute(
        request,
        &roots[0].0.package,
        &roots,
        kit,
        ComputeProfile {
            memory_pages: 64,
            stack_bytes: 256 * 1024,
            ..PROFILE
        },
        &mut Meter::new(false),
    )?;
    Ok((
        Raw::new(&wasm)?,
        descriptor
            .exports
            .into_iter()
            .map(|e| e.definition.0.name.clone())
            .collect(),
    ))
}

fn word(value: &str) -> u64 {
    match value {
        "true" => 1,
        "false" => 0,
        value => value.parse::<i128>().unwrap() as u64,
    }
}

fn integers(libraries: &Path, kit: &ComputeKit, source: &str) -> Result<usize> {
    let mut cases = Vec::new();
    let mut names = BTreeSet::new();
    for line in source
        .lines()
        .filter_map(|s| s.strip_prefix("// expect: run "))
    {
        let (call, want) = line.split_once(" = ").unwrap();
        let (name, args) = call.strip_suffix(')').unwrap().split_once('(').unwrap();
        let args: Vec<_> = args
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(word)
            .collect();
        let outcome = if want.starts_with("fail Bounds") {
            (1, 1)
        } else if want.starts_with("fail Overflow") {
            (1, 0)
        } else {
            (0, word(want.split_whitespace().next().unwrap()))
        };
        cases.push((name, args, outcome));
        names.insert(name.to_owned());
    }
    let mut source = source.to_owned();
    for name in &names {
        source = source.replace(&format!("\nfn {name}("), &format!("\npub fn {name}("));
    }
    let (mut raw, exports) = compile(libraries, kit, &source, &names)?;
    for (name, args, want) in &cases {
        let id = exports.iter().position(|s| s == name).unwrap();
        assert_eq!(
            raw.invoke(id, args, 1 << 20, u64::MAX)?,
            *want,
            "{name}{args:?}"
        );
    }
    Ok(cases.len())
}

fn floats(libraries: &Path, kit: &ComputeKit, words: &str) -> Result<usize> {
    let values = words
        .lines()
        .map(serde_json::from_str)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let mut calls = 0;
    for (key, shape) in corpus::SHAPES {
        let corpus::Replay { mut source, cases } = corpus::replay(&values, key, shape, true);
        // The raw boundary carries scalar words. Adapt the native corpus' fixed
        // input and output arrays once per operation and read each expected lane.
        let mut names = BTreeSet::new();
        for (_, name, row) in &cases {
            let entry = format!("wasm_{name}");
            if names.insert(entry.clone()) {
                let args: Vec<_> = (0..row.args.iter().map(Vec::len).sum())
                    .map(|i| format!("a{i}"))
                    .collect();
                let params = args
                    .iter()
                    .map(|arg| format!("{arg}: u64"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let mut words = args;
                words.resize(24, "0".into());
                writeln!(
                    source,
                    "pub fn {entry}(lane: u64, {params}) -> u64 {{\n    let words = native_{name}([{}])\n    words[lane]\n}}",
                    words.join(", ")
                )?;
            }
        }
        let (mut raw, exports) = compile(libraries, kit, &source, &names)?;
        for (line, name, row) in cases {
            let id = exports
                .iter()
                .position(|s| s == &format!("wasm_{name}"))
                .unwrap();
            let want = match row.error {
                Some("NaN") => vec![1; shape.lanes + 1],
                Some("OutOfRange") => vec![2; shape.lanes + 1],
                None if row.op == "to_int" => [vec![0], row.want].concat(),
                None => row.want,
                Some(error) => return Err(format!("unexpected float oracle error {error}").into()),
            };
            let mut args = vec![0];
            args.extend(row.args.into_iter().flatten());
            for (lane, word) in want.into_iter().enumerate() {
                args[0] = lane as u64;
                assert_eq!(
                    raw.invoke(id, &args, 1 << 20, u64::MAX)?,
                    (0, word),
                    "{key} row {} {name} lane {lane}",
                    line + 1
                );
                calls += 1;
            }
        }
    }
    Ok(calls)
}

fn native_offsets(kit: &ComputeKit) -> Result<()> {
    // The native layout puts b at 0, v at 8, and a at 40. Read bytes laid
    // out by hand so a matching shift in both wasm32 stores and reads fails.
    let source = r#"core v1
type t0 = own "Holder" { a: u8, v: v8xf32, b: u64 }
static d0 = align 8 hex 88776655443322110000803f00000040000000800000c07f000080bf000080ff0000807fdb0f49c05a00000000000000
sig g0 = () -> (u32, u32)
inst n0 = fixture@1/simd/native_offsets [] []
fn f0 = n0 g0 {
 addr a0 = v0 : t0
 addr a1 = a0 field 1 : v8xf32
b0():
 v0: ptr = static d0
 address a0
 address a1
 v1: v8xf32 = read a1
 v2: f32 = simd_extract v1, 0
 v3: f32 = simd_extract v1, 7
 v4: u32 = reinterpret v2
 v5: u32 = reinterpret v3
 return v4, v5
}
"#;
    let module = text::parse(source).map_err(|e| format!("{e:?}"))?;
    wf::module(&module).map_err(|e| format!("{e:?}"))?;
    let roots = [module.identity(module.functions[0].instance)];
    let bytes = super::link(&module, &roots, kit, PROFILE)?;
    let mut raw = Raw::new(&bytes)?;
    assert_eq!(raw.invoke(0, &[], 0, 0)?, (0, 0x3f800000));
    assert_eq!(raw.word(1)?, 0xc0490fdb);
    println!("simd native offsets: first and last f32 lanes matched the native record");
    Ok(())
}

pub(super) fn check(checkout: &Path, kit: &ComputeKit) -> Result<()> {
    let libraries = checkout.join("core");
    let fixtures = libraries.join("front/fixtures");
    super::digests::replay(
        &libraries,
        &libraries.join("std/tests"),
        kit,
        "base64",
        &["rfc4648", "vector_blocks_match_rfc4648"],
    )?;
    for name in [
        "simd-stored",
        "simd-operations",
        "simd-differential",
        "simd-crypto",
    ] {
        integer_fixture(checkout, kit, name)?;
    }
    native_offsets(kit)?;
    let calls = floats(
        &libraries,
        kit,
        &fs::read_to_string(fixtures.join("float-simd/words.jsonl"))?,
    )?;
    println!("float-simd: {calls} Wasmtime lane results agreed with the stored oracle");
    Ok(())
}

pub(super) fn integer_fixture(checkout: &Path, kit: &ComputeKit, name: &str) -> Result<()> {
    let libraries = checkout.join("core");
    let file = libraries
        .join("front/fixtures")
        .join(format!("{name}.hirsel"));
    let calls = integers(&libraries, kit, &fs::read_to_string(file)?)?;
    assert!(calls > 0, "{name} has no expected calls");
    println!("{name}: {calls} Wasmtime calls agreed with the corpus");
    Ok(())
}
