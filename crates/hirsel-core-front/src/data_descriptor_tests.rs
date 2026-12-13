use super::*;
use crate::tests::inputs_with_std;
use hirsel_core_ids::PackageId;
use std::collections::BTreeMap;

const ORDERS: &str = include_str!("../../hirsel-config-schema/fixtures/orders_v1.hirsel");

#[test]
fn compiler_and_bootstrap_descriptors_agree() {
    let orders = Descriptor::lower("orders_v1", ORDERS, "Site").unwrap();
    let mut roots = BTreeMap::<_, Vec<_>>::new();
    for descriptor in hirsel_config_schema::catalog().into_iter().chain([&orders]) {
        roots
            .entry(descriptor.module())
            .or_default()
            .push(descriptor);
    }
    for (module, embedded) in roots {
        let source = match hirsel_config_schema::schema_sources(module) {
            Some(files) => files
                .iter()
                .map(|&(_, text)| text)
                .collect::<Vec<_>>()
                .join("\n"),
            None if module == "orders_v1" => ORDERS.to_owned(),
            None => panic!("no schema sources for {module}"),
        };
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
        for embedded in embedded {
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
            let compiler = if (module, root) == ("user_v1", "Config") {
                compiler.with_empty_list_default("git_auth").unwrap()
            } else {
                compiler
            };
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
}
