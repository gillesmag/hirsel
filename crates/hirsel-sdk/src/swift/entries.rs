use super::{Error, Slice, identifier};
use sha2::{Digest, Sha256};
use std::fmt::Write;

pub(super) fn render(projection: &[u8], slices: &[Slice]) -> Result<String, Error> {
    let mut swift = String::from("import Foundation\n");
    writeln!(
        swift,
        "let manifest_fp = Data({:?})",
        Sha256::digest(projection).as_slice()
    )?;
    for slice in slices {
        let segment = identifier(slice.apple.xcframework_slice);
        writeln!(swift, "let {segment} = Data({:?})", slice.digest)?;
    }
    writeln!(
        swift,
        "\nfunc embeddedImage() -> (digest: Data, target: String, allowance: UInt64) {{"
    )?;
    for (i, slice) in slices.iter().enumerate() {
        let conditional = if i == 0 { "#if" } else { "#elseif" };
        let os = slice.apple.swiftpm_platform;
        let variant = match (slice.apple.family, slice.apple.llvm_environment) {
            ("ios", "simulator") => " && targetEnvironment(simulator)",
            ("ios", _) => " && !targetEnvironment(simulator)",
            _ => "",
        };
        writeln!(swift, "    {conditional} os({os}){variant}")?;
        // Entries.swift also imports the module that supplies this slice's header.
        writeln!(
            swift,
            "    hirsel_embed_v2_require_anchor_{}()",
            slice.anchor
        )?;
        let manifest: serde_json::Value = serde_json::from_slice(&slice.manifest)?;
        let allowance = manifest["launch"]["n_place"]
            .as_str()
            .ok_or("missing Place allowance")?
            .parse::<u64>()?;
        writeln!(
            swift,
            "    return ({}, {:?}, {allowance})",
            identifier(slice.apple.xcframework_slice),
            slice.apple.triple
        )?;
    }
    writeln!(
        swift,
        "    #else\n    #error(\"This package requires an Apple XCFramework slice\")\n    #endif\n}}"
    )?;
    Ok(swift)
}
