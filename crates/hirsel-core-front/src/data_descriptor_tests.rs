use super::*;
use crate::tests::inputs_with_std;
use hirsel_core_ids::PackageId;
use std::collections::BTreeMap;

const GRANTS: &str = include_str!("../../hirsel-config-schema/schemas/grants.hirsel");
const ORDERS: &str = include_str!("../../hirsel-config-schema/fixtures/orders_v1.hirsel");

#[test]
fn compiler_and_bootstrap_descriptors_agree() {
    let sources: &[(&str, &[&str])] = &[
        (
            "pkg_v1",
            &[
                include_str!("../../hirsel-config-schema/schemas/pkg_v1.hirsel"),
                include_str!("../../../core/programs/runner/edge-policy-schema.hirsel"),
                GRANTS,
            ],
        ),
        (
            "user_v1",
            &[
                include_str!("../../hirsel-config-schema/schemas/user_v1.hirsel"),
                GRANTS,
            ],
        ),
        (
            "host_v1",
            &[
                include_str!("../../hirsel-config-schema/schemas/host_v1.hirsel"),
                include_str!("../../../core/programs/platform/host-settings.hirsel"),
                GRANTS,
            ],
        ),
        (
            "exec_v1",
            &[include_str!(
                "../../hirsel-config-schema/schemas/exec_v1.hirsel"
            )],
        ),
        (
            "toolchain_v1",
            &[include_str!(
                "../../hirsel-config-schema/schemas/toolchain_v1.hirsel"
            )],
        ),
        (
            "workloads_v1",
            &[
                include_str!("../../hirsel-config-schema/schemas/workloads_v1.hirsel"),
                GRANTS,
            ],
        ),
        (
            "product_v1",
            &[
                include_str!("../../hirsel-config-schema/schemas/product_v1.hirsel"),
                GRANTS,
            ],
        ),
        (
            "registry",
            &[include_str!(
                "../../../core/programs/registry_policy/policy-schema.hirsel"
            )],
        ),
        ("orders_v1", &[ORDERS]),
    ];
    let orders = Descriptor::lower("orders_v1", ORDERS, "Site").unwrap();
    let mut roots = BTreeMap::<_, Vec<_>>::new();
    for descriptor in hirsel_config_schema::catalog().into_iter().chain([&orders]) {
        roots
            .entry(descriptor.module())
            .or_default()
            .push(descriptor);
    }
    for &(module, fragments) in sources {
        let source = fragments.join("\n");
        let (index, modules) = inputs_with_std(&source, module);
        assert!(
            index.diagnostics.is_empty(),
            "{module}: {:?}",
            index.diagnostics
        );
        let program = Program::declare(&index, &modules);
        let app = modules.last().unwrap().id;
        let issues: Vec<_> = program
            .refusals
            .iter()
            .filter(|r| r.primary.module == app)
            .collect();
        assert!(issues.is_empty(), "{module}: {issues:?}");
        for embedded in roots.remove(module).unwrap() {
            let root = embedded.root();
            let path = DefPath::from(hirsel_core_ids::ItemPath {
                package: PackageId {
                    name: "app".into(),
                    version: "1".into(),
                },
                modules: vec![module.into()],
                name: root.into(),
            });
            let compiler = program.data_descriptor(&path, module).unwrap();
            assert_eq!(compiler.bytes(), embedded.bytes(), "{module}.{root}");
            assert_eq!(compiler.digest(), embedded.digest());
            if module == "orders_v1" {
                let doc = hirsel_data::decode(
                    include_bytes!("../../hirsel-config-schema/fixtures/site.hcfg"),
                    &[&compiler],
                    Default::default(),
                )
                .unwrap();
                assert_eq!(doc.value["retries"], "3");
            }
        }
    }
    assert!(roots.is_empty(), "missing sources for {:?}", roots.keys());
}
