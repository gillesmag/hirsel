//! Replay the std digest and checksum vectors through the compute entry.
use super::{CheckRequest, ComputeKit, DefPath, Driver, Error, Meter, PROFILE, Path, Raw};
use hirsel_core_driver::prelude::*;
use hirsel_core_eval::{Outcome, PureInput, PureModule, run_pure};
use hirsel_core_ir::Identity;
use hirsel_core_resolve::ModuleSource;
use std::{fs, process::Command};

const CORPORA: &[(&str, &[&str])] = &[
    (
        "sha1",
        &[
            "rfc3174_short",
            "rfc3174_million",
            "rfc3174_repeat",
            "rfc3174_streamed",
            "cavp_sha1",
            "span_boundaries",
            "blocks_step_bound",
        ],
    ),
    (
        "sha256",
        &[
            "nist_vectors",
            "nist_bytewise",
            "nist_million",
            "cavp_sha256",
            "snapshot_and_ranges",
            "lengths_0_19",
            "lengths_20_39",
            "lengths_40_59",
            "lengths_60_79",
            "lengths_80_99",
            "lengths_100_119",
            "lengths_120_139",
            "lengths_140_159",
            "lengths_160_179",
            "lengths_180_199",
            "lengths_200_200",
        ],
    ),
    (
        "sha512",
        &[
            "cavp_512_short",
            "cavp_512_long",
            "cavp_384_short",
            "cavp_384_long",
            "nist_examples",
            "bulk_step_bound",
            "splits_0_127",
            "splits_128_191",
            "splits_192_255",
            "splits_256_300",
            "million_a",
            "finish_preserves_state",
        ],
    ),
    (
        "crc32",
        &[
            "ieee_vectors",
            "ieee_contract",
            "castagnoli_contract",
            "nvme_and_combine_contract",
        ],
    ),
    (
        "check",
        &[
            "reference_lengths",
            "streaming_splits",
            "published_vectors",
            "streaming_block_boundaries",
            "stripes_step_bound",
            "stripe_secret_bounds",
        ],
    ),
];

pub(super) fn check(checkout: &Path, kit: &ComputeKit) -> Result<(), Box<dyn Error>> {
    let libraries = checkout.join("core");
    let tests = libraries.join("std/tests");
    let mut failures = Vec::new();
    for &(name, cases) in CORPORA {
        if let Err(error) = replay(&libraries, &tests, kit, name, cases) {
            failures.push(format!("{name}: {error}"));
        }
    }
    if let Err(error) = accounting(&libraries, kit) {
        failures.push(format!("digest accounting: {error}"));
    }
    if !failures.is_empty() {
        return Err(failures.join("\n").into());
    }
    Ok(())
}

pub(super) fn replay(
    libraries: &Path,
    tests: &Path,
    kit: &ComputeKit,
    name: &str,
    cases: &[&str],
) -> Result<(), Box<dyn Error>> {
    let temp = tempfile::tempdir()?;
    let mut request = CheckRequest::libraries(libraries, &temp.path().join("store"))?;
    let std = request
        .inputs
        .packages
        .iter_mut()
        .find(|p| p.package.name == "std")
        .unwrap();
    let module = format!("wasm_{name}_laws");
    let mut source = fs::read_to_string(tests.join(format!("{name}.hirsel")))?;
    if source.starts_with("// test-vectors\n") {
        let generator = tests.join("vectors").join(name).join("generate.py");
        let output = Command::new("python3").arg(&generator).output()?;
        if !output.status.success() {
            return Err(format!(
                "{}: {}",
                generator.display(),
                String::from_utf8_lossy(&output.stderr)
            )
            .into());
        }
        source.push('\n');
        source.push_str(&String::from_utf8(output.stdout)?);
    }
    for case in cases {
        let signature = format!("\nfn {case}(");
        assert!(
            source.contains(&signature),
            "missing corpus function {case}"
        );
        source = source.replace(&signature, &format!("\npub fn {case}("));
    }
    let file = temp.path().join(format!("{module}.hirsel"));
    fs::write(&file, source)?;
    std.sources.push(ModuleSource {
        package_path: None,
        file,
        modules: vec![module.clone()],
        signatures: false,
        foreign: None,
        captured: None,
    });
    let roots: Vec<_> = cases
        .iter()
        .map(|name| DefPath::from_full(&format!("std@1/{module}/{name}")).unwrap())
        .collect();
    let (desc, module) = Driver::new(hirsel_compiler_id::IDENTITY).compile_compute(
        request,
        &roots[0].0.package,
        &roots,
        kit,
        super::ComputeProfile {
            memory_pages: 64,
            stack_bytes: 256 * 1024,
            ..PROFILE
        },
        &mut Meter::new(false),
    )?;
    let mut raw = Raw::new(&module)?;
    for (id, export) in desc.exports.iter().enumerate() {
        let actual = raw.invoke(id, &[], 2 * 1024 * 1024, u64::MAX)?;
        let expected = match export.definition.0.name.as_str() {
            "stripe_secret_bounds" => (1, 1),
            _ => (0, 1),
        };
        if actual != expected {
            return Err(format!(
                "{} returned {actual:?}, expected {expected:?}",
                export.definition
            )
            .into());
        }
    }
    println!(
        "{name}: {} Wasmtime corpus laws passed in {} module bytes",
        roots.len(),
        module.len()
    );
    Ok(())
}

fn accounting(libraries: &Path, kit: &ComputeKit) -> Result<(), Box<dyn Error>> {
    let temp = tempfile::tempdir()?;
    let mut request = CheckRequest::program(
        &libraries.join("programs/wasm_laws"),
        libraries,
        &temp.path().join("store"),
    )?;
    request.entry = None;
    let root = DefPath::from_full("hirsel.ai/wasm_laws@1/compute/digest_accounting").unwrap();
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    let mut meter = Meter::new(false);
    let (_, wasm) = driver.compile_compute(
        request.clone(),
        &root.0.package,
        std::slice::from_ref(&root),
        kit,
        PROFILE,
        &mut meter,
    )?;
    let identity = Identity::plain(root);
    let product = driver.check(request, &mut meter)?;
    let units = product
        .units(
            [identity.clone()],
            hirsel_core_driver::InstanceLimit::fixed(1024),
        )
        .map_err(|e| e.to_string())?;
    let (module, function) = hirsel_core_materialize::join(&units.modules()?, &identity)?;
    let eval = run_pure(
        &PureModule::new(&module),
        function,
        &[],
        PureInput {
            limit: 65536,
            ..PureInput::default()
        },
    );
    let mut raw = Raw::new(&wasm)?;
    let actual = raw.invoke(0, &[], 65536, u64::MAX)?;
    if actual != (0, 0) || eval.outcome != Outcome::Returned(vec![0]) {
        return Err(format!(
            "Wasmtime returned {actual:?}. Eval returned {:?} with {:?}",
            eval.outcome, eval.chain
        )
        .into());
    }
    println!(
        "11 digest operations matched Eval at exact and one-under step bounds with zero byte credit"
    );
    Ok(())
}
