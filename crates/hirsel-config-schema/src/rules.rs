// Built-in schema sources and their rule artifacts. `build.rs` includes this
// file; the library exports it for the generator (`hirsel builtin-rules`),
// so the build and the generator join every schema source the same way.

/// Each built-in module, its roots and whether it joins `grants.hirsel`.
pub const MODULES: &[(&str, &[&str], bool)] = &[
    (
        "pkg_v1",
        &["Package", "Workspace", "Stack", "VectorTests", "Lock"],
        true,
    ),
    ("registry", &["Settings"], false),
    ("user_v1", &["Config"], true),
    (
        "host_v1",
        &[
            "Host",
            "FleetDnsSteering",
            "Decision",
            "Network",
            "DevSession",
            "ResidentSession",
            "PackSession",
        ],
        true,
    ),
    ("exec_v1", &["Policy"], false),
    ("runner_profile_v1", &["RunnerProfileV1"], false),
    ("product_v1", &["Product", "HostInventoryV1"], true),
    ("toolchain_v1", &["Packages"], false),
    ("workloads_v1", &["Config"], true),
];

/// A hooked built-in root ships `rules/<module>.<Root>.witness`: this header
/// line, `source <SHA-256 of the joined schema source>`, `witness <length>`,
/// then the compiler witness of the root and its rule image.
pub const ARTIFACT: &str = "hirsel.builtin.rules.v1";

/// The schema files `module` joins, relative to the crate's `schemas`
/// directory, in join order.
pub fn parts(module: &str, with_grants: bool) -> Vec<String> {
    let mut parts = vec![if module == "registry" {
        "../../../core/programs/registry_policy/policy-schema.hirsel".to_owned()
    } else {
        format!("{module}.hirsel")
    }];
    if module == "host_v1" {
        parts.push("../../../core/programs/platform/host-settings.hirsel".into());
    }
    if module == "pkg_v1" {
        parts.push("../../../core/programs/runner/edge-policy-schema.hirsel".into());
    }
    if with_grants {
        parts.push("grants.hirsel".into());
    }
    parts
}

/// The hex SHA-256 an artifact's `source` line records.
pub fn source_digest(source: &str) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(source.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A rule artifact: the header, then the witness and the rule image.
pub fn artifact(source_digest: &str, witness: &[u8], image: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "{ARTIFACT}\nsource {source_digest}\nwitness {}\n",
        witness.len()
    )
    .into_bytes();
    out.extend_from_slice(witness);
    out.extend_from_slice(image);
    out
}

/// The witness and rule image of an artifact built from `source_digest`.
pub fn open_artifact<'a>(
    bytes: &'a [u8],
    source_digest: &str,
) -> Result<(&'a [u8], &'a [u8]), String> {
    let mut rest = bytes;
    let mut line = || -> Result<&str, String> {
        let end = rest
            .iter()
            .position(|&b| b == b'\n')
            .ok_or("truncated header")?;
        let text = std::str::from_utf8(&rest[..end]).map_err(|_| "header is not UTF-8")?;
        rest = &rest[end + 1..];
        Ok(text)
    };
    if line()? != ARTIFACT {
        return Err(format!("not a {ARTIFACT} artifact"));
    }
    let digest = line()?
        .strip_prefix("source ")
        .ok_or("no source line")?
        .to_owned();
    let len: usize = line()?
        .strip_prefix("witness ")
        .and_then(|n| n.parse().ok())
        .ok_or("no witness line")?;
    if digest != source_digest {
        return Err(format!(
            "built from source {digest}, but the schema source is now {source_digest}"
        ));
    }
    if len > rest.len() {
        return Err("truncated witness".into());
    }
    Ok(rest.split_at(len))
}
