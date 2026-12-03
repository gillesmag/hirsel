use super::*;
use crate::code_admission::packed::compress_pack;
use hirsel_core_ir::normal::PackedClosureBuilder;
use hirsel_core_ir::release_recipe::BodyRef;

#[test]
fn runtime_place_projection_reads_each_selected_pack_once() {
    let dir = tempfile::tempdir().unwrap();
    let store = CodeStore::new(dir.path());
    let mut packs = Vec::new();
    let mut units = BTreeMap::new();
    let mut addresses = BTreeMap::new();
    let mut bodies = Vec::new();
    for (pack, names) in ["bd", "ac", "e"].into_iter().enumerate() {
        let mut builder = PackedClosureBuilder::default();
        for name in names.chars() {
            let module = hirsel_core_ir::text::parse(&format!(
                "core v1\nsig g0 = () -> ()\ninst n0 = app@1/main/{name} [] []\n\
                 fn f0 = n0 g0 {{\nb0:\n  return\n}}\n"
            ))
            .unwrap();
            let positions = hirsel_core_ir::source::SourceMap::default();
            let (encoded, annex) =
                normal::encode_with_annex(&module, FuncId(0), &positions.positions());
            let annex_bytes = annex.encode();
            let body = ObjectRef {
                hash: ObjectKind::Body.hash(&encoded.bytes),
                len: encoded.bytes.len() as u64,
            };
            let code = BodyRef {
                body,
                annex: ObjectRef {
                    hash: ObjectKind::Annex.hash(&annex_bytes),
                    len: annex_bytes.len() as u64,
                },
                pack: Some(pack as u32),
            };
            builder
                .add_body(body.hash, &encoded.bytes, &annex_bytes)
                .unwrap();
            let id = Identity::plain(module.instances[0].definition.clone());
            addresses.insert(id.clone(), Group::member_address(body.hash, 0));
            units.insert(
                id,
                AssemblyUnit {
                    code,
                    module: (),
                    values: Vec::new(),
                    annex: Arc::new(annex),
                    builtins: Vec::new(),
                    dependencies: Vec::new(),
                },
            );
            if name != 'e' {
                bodies.push(body.hash);
            }
        }
        let packed = compress_pack(&builder.encode()).unwrap();
        packs.push(store.put(ObjectKind::Body, &packed).unwrap());
    }
    bodies.sort_unstable();
    let serving = ExportClosure {
        units,
        addresses: Arc::new(addresses),
    };
    let source = BodySource::store(store, None, &packs);
    let mut decoded_order = Vec::new();
    let projected = project_place(&serving, &bodies, &source, |identity, _, _, module| {
        assert_eq!(module.instances[0].definition, identity.definition);
        decoded_order.push(identity.definition.0.name.clone());
        Ok(AdmittedModule::owned(module))
    })
    .unwrap();
    assert_eq!(source.pack_loads(), [0, 1]);
    assert_eq!(decoded_order, ["b", "d", "a", "c"]);
    let mut canonical_order = Vec::new();
    for (identity, unit) in projected.units {
        assert_eq!(
            unit.module.module().instances[0].definition,
            identity.definition
        );
        assert_eq!(projected.addresses[&identity], serving.addresses[&identity]);
        canonical_order.push(identity.definition.0.name.clone());
    }
    assert_eq!(canonical_order, ["a", "b", "c", "d"]);
    assert_eq!(projected.addresses.len(), canonical_order.len());
}
