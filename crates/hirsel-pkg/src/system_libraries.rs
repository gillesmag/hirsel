//! FFI-3 names and MIN-6's first admitting release, shared by both package readers.
use hirsel_core_ids::hirsel_version::Core;
use std::{collections::BTreeMap, sync::LazyLock};

#[derive(serde::Deserialize)]
struct Library<'a> {
    since: &'a str,
}

type Registry = BTreeMap<&'static str, BTreeMap<&'static str, Library<'static>>>;
static REGISTRY: LazyLock<Registry> = LazyLock::new(|| {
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
    let family = match Target::from_triple(target).map(Target::os) {
        Some(Os::Macos) => "darwin",
        Some(Os::Linux) => "linux",
        Some(Os::Ios) | None => "",
    };
    let row = REGISTRY
        .get(family)
        .and_then(|libs| libs.get(library))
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
        for (target, family) in [
            ("aarch64-apple-darwin", "darwin"),
            ("aarch64-unknown-linux-gnu", "linux"),
            ("x86_64-unknown-linux-gnu", "linux"),
        ] {
            for (lib, row) in &REGISTRY[family] {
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
