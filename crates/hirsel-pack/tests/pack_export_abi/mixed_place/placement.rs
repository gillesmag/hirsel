use super::*;
use hirsel_code::Refusal;
use serde_json::Value;
use std::collections::BTreeMap;

pub(super) fn assert_placement<const N: usize>(
    bytes: &[u8],
    audit: &[u8],
    roots: [(&str, String); N],
) {
    let audit: Value = serde_json::from_slice(audit).unwrap();
    let placement = &audit["result"]["native"]["placement"];
    let observed = placement["roots"].as_array().unwrap();
    let roles = observed
        .iter()
        .map(|root| {
            (
                root["role"].as_str().unwrap(),
                root["name"].as_str().unwrap(),
            )
        })
        .collect::<BTreeMap<_, _>>();
    assert_eq!(observed.len(), N);
    assert_eq!(
        roles,
        roots
            .iter()
            .map(|(role, name)| (*role, name.as_str()))
            .collect()
    );

    let module = Module::parse(bytes).unwrap();
    let config = |mask| {
        hirsel_pack::config(
            module.header.policy,
            mask,
            256 << 20,
            256 << 20,
            hirsel_compiler::DEFAULT_RETIRED_BYTES,
        )
    };
    let digest = hirsel_mod::digest(bytes);
    let install = |mask| {
        let loader = Loader::new(config(mask)).unwrap();
        loader.admit(module.header.key(), digest);
        loader.image(bytes, true).map(|_| ())
    };
    let serving = hirsel_code::ServingInstaller::new(config(Mask::PROVIDER)).unwrap();
    let pools = placement["pools"].as_array().unwrap();
    assert_eq!(pools.len(), 3);
    for (name, actual) in [
        ("pure", install(Mask::PURE)),
        ("provider", install(Mask::PROVIDER)),
        ("serving", serving.install(bytes, digest).map(|_| ())),
    ] {
        let verdict = pools.iter().find(|pool| pool["pool"] == name).unwrap();
        match actual {
            Ok(()) => assert_eq!(verdict["verdict"], "admits", "{name}"),
            Err(Refusal::Import(row)) => {
                assert_eq!(verdict["verdict"], "blocked", "{name}");
                assert!(
                    verdict["imports"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|import| import["row"] == row),
                    "{name} refused row {row}, report says {verdict}"
                );
            }
            Err(error) => panic!("{name} refused outside PACK-7: {error:?}"),
        }
    }
}
