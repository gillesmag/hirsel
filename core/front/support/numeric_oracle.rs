//! Run B1's independent words through the bounded routines in a dependency.
use hirsel_core_resolve::{CorpusManifest, PackageManifest};
use std::path::Path;

pub fn add_dependency(inputs: &mut CorpusManifest, core: &Path) {
    let id = hirsel_core_ids::PackageId {
        name: "arithmetic".into(),
        version: "1".into(),
    };
    let mut producer = PackageManifest::directory(
        &core.join("front/fixtures/numeric-generics/oracle"),
        id.clone(),
        false,
    )
    .unwrap();
    producer.dependencies.push(inputs.core.clone());
    inputs
        .packages
        .iter_mut()
        .find(|p| p.package.name == "app")
        .unwrap()
        .dependencies
        .push(id);
    inputs.packages.push(producer);
}

pub fn consumer() -> String {
    let mut source = String::from("// library: numeric-oracle\n");
    source.push_str(include_str!(
        "../fixtures/numeric-generics/consumer/words.hirsel"
    ));
    let producer = include_str!("../fixtures/numeric-generics/oracle/arithmetic.hirsel");
    for line in include_str!("../cases/body/numeric-float.hirsel").lines() {
        let Some(run) = line.strip_prefix("// expect: run ") else {
            continue;
        };
        source.push_str("// expect: run ");
        if let Some((failure, _)) = run.split_once('@') {
            let expression = if failure.starts_with("checked_sum(") {
                "x + 1"
            } else {
                "x / y"
            };
            let line = producer
                .lines()
                .position(|l| l.trim() == expression)
                .unwrap()
                + 1;
            source.push_str(&format!(
                "{failure}@arithmetic@1/arithmetic.hirsel:{line}:5"
            ));
        } else {
            source.push_str(run);
        }
        source.push('\n');
    }
    source
}

pub const INTEGER_TYPES: [&str; 8] = ["i8", "u8", "i16", "u16", "i32", "u32", "i64", "u64"];

pub fn integers(ty: &str) -> String {
    let producer = include_str!("../fixtures/numeric-generics/oracle/arithmetic.hirsel");
    let (_, kernel) = producer.split_once("resource type Held").unwrap();
    let (resource, routine) = kernel.split_once("pub fn exercise[I: integer]").unwrap();
    let signature = format!("(op: u8, x: {ty}, y: {ty}, wide: u64, signed: i64) -> {ty}");
    let concrete = routine.replace(" I", &format!(" {ty}"));
    format!(
        "// library: numeric-oracle\nresource type Held{resource}fn concrete{concrete}\nfn mono{signature} {{ concrete(op, x, y, wide, signed) }}\nfn generic{signature} {{ arithmetic.exercise(op, x, y, wide, signed) }}\n"
    )
}

/// Expected words are signed decimal for signed arguments and results, as in the B1 oracle.
pub fn integer_cases(ty: &str) -> Vec<([i128; 5], Result<i128, &'static str>)> {
    let width: u32 = ty[1..].parse().unwrap();
    let signed = ty.starts_with('i');
    let high_bit = 1i128 << (width - 1);
    let max = if signed {
        high_bit - 1
    } else {
        2 * high_bit - 1
    };
    let top = if signed { -high_bit } else { high_bit };
    let mut cases = vec![
        ([0, max, 1, 0, 0], Err("Overflow")),
        ([1, 1, 0, 0, 0], Err("Division")),
        ([3, 1, width.into(), 0, 0], Err("Overflow")),
        (
            [4, top, (width - 1).into(), 0, 0],
            Ok(if signed { -1 } else { 1 }),
        ),
        ([5, max, 1, 0, 0], Ok(0)),
        ([5, max - 1, 1, 0, 0], Ok(max)),
        ([6, 0, 0, max, 0], Ok(max)),
        ([8, max, max, 0, 0], Ok(1)),
        ([9, 1, 0, 0, 0], Ok(1)),
    ];
    if signed {
        cases.extend([
            ([1, top, -1, 0, 0], Err("Overflow")),
            ([2, top, -1, 0, 0], Ok(0)),
            ([9, top, 0, 0, 0], Err("Overflow")),
        ]);
    }
    if ty == "u64" {
        cases.push(([7, 0, 0, 0, -1], Err("Overflow")));
    } else {
        cases.push(([6, 0, 0, max + 1, 0], Err("Overflow")));
    }
    cases
}
