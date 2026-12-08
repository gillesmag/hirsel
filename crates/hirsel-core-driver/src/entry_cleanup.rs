//! Return destinations belong to the run boundary. Use the ordinary FORM drop
//! instruction so an Error's owner is cleaned before the process reports it.
use hirsel_core_ids::DefPath;
use hirsel_core_ir::*;

pub(super) fn result_cleanup(source: &Module, result: TypeId, entry: &DefPath) -> Module {
    let mut module = Module {
        types: source.types.clone(),
        signatures: source.signatures.clone(),
        pointees: source.pointees.clone(),
        instances: source.instances.clone(),
        functions: source
            .functions
            .iter()
            .map(|f| Function {
                versioned: f.versioned,
                cold: f.cold,
                pack_export: f.pack_export,
                instance: f.instance,
                signature: f.signature,
                body: None,
            })
            .collect(),
        ..Module::default()
    };
    let mut path = entry.clone();
    path.item_mut().name.push_str(".$result_cleanup");
    let instance = InstanceId(module.instances.len() as u32);
    module.instances.push(InstanceKey {
        definition: path,
        arguments: vec![],
        dictionaries: vec![],
    });
    let signature = SigId(module.signatures.len() as u32);
    let taken = Param::Address {
        place: hirsel_core_ir::PlaceTy::Declared(result),
        loan: Loan::Take,
    };
    module
        .signatures
        .push(Signature::new(vec![taken], vec![], None));
    let result_pt = hirsel_core_layout::PtRef(module.pointees.len() as u32);
    module
        .pointees
        .push(Pointee::Place(PlaceTy::Declared(result)));
    module.functions.push(Function {
        versioned: false,
        cold: false,
        pack_export: false,
        instance,
        signature,
        body: Some(Body {
            values: vec![Ty::Ptr(result_pt)],
            addresses: vec![AddressInfo {
                base: AddressBase::Value(ValueId(0)),
                steps: PoolRange::EMPTY,
                ty: PlaceTy::Declared(result),
            }],
            blocks: vec![
                Block {
                    params: PoolRange::new(0, 1),
                    insts: PoolRange::new(0, 2),
                    anchor: None,
                    decision: false,
                },
                Block {
                    params: PoolRange::EMPTY,
                    insts: PoolRange::new(2, 0),
                    anchor: None,
                    decision: false,
                },
            ],
            terminators: vec![Terminator::Return(PoolRange::EMPTY), Terminator::Propagate],
            insts: vec![
                Inst::Address {
                    address: AddressId(0),
                    fail: None,
                },
                Inst::Drop {
                    address: AddressId(0),
                    ty: result,
                    fail: Some(BlockId(1)),
                },
            ],
            inst_anchors: vec![None, None],
            pools: Pools {
                values: vec![ValueId(0)],
                ..Pools::default()
            },
            ..Body::default()
        }),
    });
    // Keep the drop's type and finalizer closure. Call-site signatures and static
    // pointees from the entry body belong to that body alone.
    normal::retain(&module, FuncId((module.functions.len() - 1) as u32)).1
}
