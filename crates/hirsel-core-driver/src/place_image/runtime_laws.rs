use super::*;
use crate::code_admission::packed::compress_pack;
use crate::test_fixtures::admission::{Fixture, TARGET, limits};
use hirsel_core_ir::address::Binding;
use hirsel_core_ir::normal::PackedClosureBuilder;
use hirsel_core_ir::release_recipe::BodyRef;

#[test]
fn runtime_place_projection_reads_each_selected_pack_once() {
    let dir = tempfile::tempdir().unwrap();
    let store = CodeStore::new(dir.path());
    let mut fixture = Fixture::new("e");
    fixture.recipe.launch.exit_status = true;
    let mut packs = Vec::new();
    let mut units = BTreeMap::new();
    let mut addresses = BTreeMap::new();
    let mut bodies = Vec::new();
    for (pack, names) in ["bd", "ac", "e"].into_iter().enumerate() {
        let mut builder = PackedClosureBuilder::default();
        for name in names.chars() {
            let module = if name == 'e' {
                hirsel_core_ir::text::parse(DESCRIBE_ENTRY).unwrap()
            } else {
                hirsel_core_ir::text::parse(&format!(
                    "core v1\nsig g0 = () -> ()\ninst n0 = app@1/main/{name} [] []\n\
                 fn f0 = n0 g0 {{\nb0:\n  return\n}}\n"
                ))
                .unwrap()
            };
            let positions = hirsel_core_ir::source::SourceMap::default();
            let (encoded, mut annex) =
                normal::encode_with_annex(&module, FuncId(0), &positions.positions());
            if name == 'e' {
                annex.1 = Some(Vec::new());
                fixture.recipe.exports[0].signature = normal::signature(&module, FuncId(0));
            }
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
            let slots = encoded
                .slots
                .iter()
                .map(|slot| Binding::External(addresses[&slot.identity(&module)]))
                .collect();
            let address = fixture.group(&[(code, slots)], 0);
            addresses.insert(id.clone(), address);
            fixture.recipe.bodies.push(code);
            if name == 'e' {
                fixture.recipe.exports[0].address = address;
            }
            units.insert(
                id,
                AssemblyUnit {
                    code,
                    module: (),
                    values: Vec::new(),
                    annex: crate::code_admission::AdmittedAnnex::decoded(Arc::new(annex)),
                    builtins: Vec::new(),
                    dependencies: Vec::new(),
                    builtin_identities: Vec::new(),
                    has_pack_exports: false,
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
    let source = Arc::new(BodySource::store(store.clone(), None, &packs));
    let mut decoded_order = Vec::new();
    let projected = project_place(&serving, &bodies, &source, |identity, module| {
        let module = module.into_module();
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

    // Describe joins in identity order, which alternates packs for a, b, c and d.
    fixture.recipe.packs = packs.clone();
    fixture.recipe.packs.sort_by_key(|pack| pack.hash);
    for code in &mut fixture.recipe.bodies {
        let hash = packs[code.pack.unwrap() as usize].hash;
        code.pack = Some(
            fixture
                .recipe
                .packs
                .binary_search_by_key(&hash, |p| p.hash)
                .unwrap() as u32,
        );
    }
    fixture.recipe.bodies.sort_by_key(|code| code.body.hash);
    for group in &fixture.recipe.groups {
        fixture.publish_object(&store, ObjectKind::Group, *group);
    }
    let root = store
        .put(ObjectKind::Recipe, &fixture.recipe.encode())
        .unwrap();
    // A previous generation can lack a new body and contain a retired one.
    // The verified projection must still match independent pack-order assembly.
    let mut warm = crate::code_admission::admit_local(
        hirsel_compiler_id::IDENTITY,
        &store,
        root.hash,
        &limits(),
        &NativeSemantics,
    )
    .unwrap();
    let loads = warm.source().pack_loads();
    let mut order = vec![bodies[2], ContentHash::default(), bodies[0]];
    let mut export = warm.serving(true, Some(&mut order), |module| module);
    assert_eq!(
        order,
        serving
            .units
            .values()
            .map(|u| u.code.body.hash)
            .collect::<Vec<_>>()
    );
    assert_eq!(export.addresses, serving.addresses);
    let include = bodies.iter().copied().collect();
    class_install::select(
        &mut export,
        &include,
        ExportClosure {
            units: BTreeMap::new(),
            addresses: Arc::default(),
        },
    );
    assert_eq!(export.addresses, projected.addresses);
    assert_eq!(
        export
            .units
            .keys()
            .map(|id| id.definition.0.name.clone())
            .collect::<Vec<_>>(),
        canonical_order
    );
    assert_eq!(warm.source().pack_loads(), loads);

    let verified = crate::code_admission::admit_local_serving(
        hirsel_compiler_id::IDENTITY,
        &store,
        root.hash,
        &limits(),
        &NativeSemantics,
    )
    .unwrap();
    let source = verified.source();
    let launch = hirsel_core_ids::launch::Metadata::embedded(None, TARGET, 0, true);
    let result = verified.describe_packed(&launch).unwrap();
    assert_eq!(result.status, 37, "{:?}", result.stderr);
    assert_eq!(source.pack_loads(), [0, 1, 2]);
}

const DESCRIBE_ENTRY: &str = r#"core v1
type t0 = own "core@1/core/Exit" { status: u8 }
type t1 = own "Result" | Ok { } | Error { error: t0 }
sig g0 = () -> () dest t1
sig g1 = () -> ()
inst n0 = app@1/main/e [] []
inst n1 = app@1/main/a [] []
inst n2 = app@1/main/b [] []
inst n3 = app@1/main/c [] []
inst n4 = app@1/main/d [] []
fn f0 = n0 g0 {
  addr a0 = v0 : t1
  addr a1 = a0 case 1 0 : t0
  addr a2 = a1 field 0 : u8
b0(v0: ptr(place t1)):
  step
  call f1 g1 ()
  step
  call f2 g1 ()
  step
  call f3 g1 ()
  step
  call f4 g1 ()
  v1: u8 = const 37
  address a0
  set_case a0, 1
  address a1
  address a2
  store a2, v1
  return
}
fn f1 = n1 g1 extern
fn f2 = n2 g1 extern
fn f3 = n3 g1 extern
fn f4 = n4 g1 extern
"#;
