//! FFI-3 names and MIN-6's first admitting release, shared by both package readers.
use hirsel_core_ids::hirsel_version::Core;
use std::{collections::BTreeMap, sync::LazyLock};

#[derive(serde::Deserialize)]
struct Library<'a> {
    since: &'a str,
}

#[derive(serde::Deserialize)]
struct Registry<'a> {
    #[serde(borrow)]
    darwin: BTreeMap<&'a str, Library<'a>>,
    #[serde(borrow)]
    linux: BTreeMap<&'a str, Library<'a>>,
}
static REGISTRY: LazyLock<Registry<'static>> = LazyLock::new(|| {
    serde_json::from_str(include_str!(
        "../../../tools/native-toolchain/system-libraries.json"
    ))
    .expect("toolchain system library registry")
});

pub(crate) fn admit(
    target: &str,
    library: &str,
    minimum: Option<Core>,
    field: &str,
) -> Result<(), String> {
    use hirsel_core_layout::{Os, Target};
    let row = match Target::from_triple(target).map(Target::os) {
        Some(Os::Macos) => REGISTRY.darwin.get(library),
        Some(Os::Linux) => REGISTRY.linux.get(library),
        Some(Os::Ios) | None => None,
    }
    .ok_or_else(|| format!("{field}: {library} is not a system library of {target}"))?;
    let since = Core::parse(row.since).expect("first admitting release");
    if minimum.is_some_and(|declared| declared < since) {
        return Err(format!(
            "min_hirsel: {library} is a system library of {target} from Hirsel {since}; declare at least \"{since}\""
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_admitted_library_requires_its_first_release() {
        let macos = "aarch64-apple-darwin";
        for name in ["libSystem", "Security"] {
            assert!(admit(macos, name, None, "foreign.f").is_err());
        }
        for name in [
            "ScreenCaptureKit",
            "CoreMedia",
            "ApplicationServices",
            "Carbon",
            "CoreServices",
        ] {
            assert!(
                admit(
                    macos,
                    name,
                    Some(Core::parse("0.4.4").unwrap()),
                    "foreign.f"
                )
                .unwrap_err()
                .contains("0.4.5")
            );
        }
        for (target, family) in [
            ("aarch64-apple-darwin", &REGISTRY.darwin),
            ("aarch64-unknown-linux-gnu", &REGISTRY.linux),
            ("x86_64-unknown-linux-gnu", &REGISTRY.linux),
        ] {
            for (lib, row) in family {
                let since = Core::parse(row.since).unwrap();
                assert!(admit(target, lib, Some(since), "foreign.f").is_ok());
                assert!(
                    admit(target, lib, Some(Core::LOCAL), "foreign.f")
                        .unwrap_err()
                        .contains(&format!("declare at least \"{since}\""))
                );
            }
        }
    }
}
