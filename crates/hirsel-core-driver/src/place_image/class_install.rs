//! Project the original Serve into the class helper. Only callers of a changed
//! member need private code identities. The ordinary factory keeps its closure.
use super::*;
use crate::code_admission::{AdmittedModule, AssemblyUnit, BodySource, ExportClosure};
use hirsel_core_ir::{Callee, Inst, Terminator};

fn private(id: &Identity) -> Identity {
    let mut id = id.clone();
    id.definition
        .item_mut()
        .name
        .insert_str(0, "$class_install$");
    id
}

/// Keep the ordinary factory and registration inputs lazy on the verified build path.
pub(super) fn ordinary(
    serving: &ExportClosure<()>,
    bodies: &[ContentHash],
    source: &Arc<BodySource>,
) -> ExportClosure<AdmittedModule> {
    let units: BTreeMap<_, _> = serving
        .units
        .iter()
        .filter(|(_, u)| bodies.binary_search(&u.code.body.hash).is_ok())
        .map(|(id, u)| (id.clone(), stored(source, u)))
        .collect();
    let addresses = serving
        .addresses
        .iter()
        .filter(|(id, _)| units.contains_key(*id) || !serving.units.contains_key(*id))
        .map(|(id, address)| (id.clone(), *address))
        .collect();
    ExportClosure {
        units,
        addresses: Arc::new(addresses),
    }
}

fn stored(source: &Arc<BodySource>, unit: &AssemblyUnit<()>) -> AssemblyUnit<AdmittedModule> {
    AssemblyUnit {
        code: unit.code,
        values: unit.values.clone(),
        builtins: unit.builtins.clone(),
        dependencies: Vec::new(),
        annex: unit.annex.clone(),
        module: AdmittedModule::new(source.clone(), unit.code, unit.values.clone()),
    }
}

pub(super) fn project(
    main: &Identity,
    placement: &wire::Placement,
    toolchain: &[hirsel_core_ids::PackageId],
    serving: &ExportClosure<()>,
    source: &Arc<BodySource>,
    out: &mut ExportClosure<AdmittedModule>,
) -> Result<Identity, NativeStop> {
    let factory = &placement.factory.identity;
    let predicate = |id: &Identity| {
        crate::placement::runner_member(
            &id.definition,
            "class_install_projection",
            toolchain.binary_search(&id.definition.0.package).is_ok(),
        )
    };
    let by_address: BTreeMap<_, _> = serving.addresses.iter().map(|(id, at)| (*at, id)).collect();
    let mut callers = BTreeMap::<_, Vec<_>>::new();
    for (id, unit) in &serving.units {
        for dep in &unit.dependencies {
            callers.entry(*dep).or_default().push(id);
        }
    }
    let mut changed = BTreeSet::new();
    let mut pending = vec![main, factory];
    pending.extend(serving.units.keys().filter(|id| predicate(id)));
    while let Some(id) = pending.pop() {
        if changed.insert(id)
            && let Some(parents) = callers.get(&serving.addresses[id])
        {
            pending.extend(parents);
        }
    }
    let mut pending = vec![main];
    let mut seen = BTreeSet::new();
    let addresses = Arc::make_mut(&mut out.addresses);
    addresses.extend(
        serving
            .addresses
            .iter()
            .filter(|(id, _)| !serving.units.contains_key(*id))
            .map(|(id, at)| (id.clone(), *at)),
    );
    while let Some(id) = pending.pop() {
        if !seen.insert(id) {
            continue;
        }
        let unit = &serving.units[id];
        if !changed.contains(id) {
            if out.units.contains_key(id) {
                continue;
            }
            pending.extend(
                unit.dependencies
                    .iter()
                    .filter_map(|at| by_address.get(at).copied()),
            );
            addresses.insert(id.clone(), serving.addresses[id]);
            out.units.insert(id.clone(), stored(source, unit));
            continue;
        }
        let mut module = source.read_module(&unit.code)?;
        let ids: Vec<_> = module
            .functions
            .iter()
            .map(|f| module.identity(f.instance))
            .collect();
        let private_id = private(id);
        let added = bind_module(&mut module, &unit.annex, Some(&private_id.symbol()));
        let bound = binding::Bound::of(&unit.annex, Some(added));
        let map = binding::projected_sources(
            &BTreeMap::from([(private_id.clone(), Arc::new(bound))]),
            |_| true,
        )?;
        // Capture revisions before specializing: the program observes the revision
        // of the checked source item through a StaticFn.
        let revisions = (0..ids.len())
            .map(|i| {
                let f = FuncId(i as u32);
                (f, module.revision_root(f))
            })
            .collect::<Vec<_>>();
        for row in 0..module.functions.len() {
            if module.functions[row].body.is_none() {
                continue;
            }
            if &ids[row] == factory {
                refuse_factory(&mut module, row);
            } else {
                let body = module.functions[row].body.as_mut().unwrap();
                // The front emits unconsumed FunctionRefs to pin placement peers in
                // the admitted recipe. They have no value consumer in the helper.
                let used: BTreeSet<_> = body
                    .insts
                    .iter()
                    .flat_map(|i| hirsel_core_ir::extent::operands(body, i).0)
                    .chain(
                        (0..body.blocks.len())
                            .flat_map(|i| hirsel_core_ir::extent::terminator_uses(body, i)),
                    )
                    .collect();
                let mut selected = BTreeSet::new();
                for inst in &mut body.insts {
                    if let Inst::FunctionRef { result, .. } = *inst
                        && !used.contains(&result.index())
                    {
                        *inst = Inst::Const { result, bits: 0 };
                    }
                    if let Inst::Call { call } = *inst
                        && let c = &body.calls[call.index()]
                        && let Callee::Direct(f) = c.callee
                        && predicate(&ids[f.index()])
                    {
                        let [result] = c.results.get(&body.pools.values).unwrap() else {
                            return Err(NativeStop::Module(
                                "invalid class Install predicate".into(),
                            ));
                        };
                        *inst = Inst::Const {
                            result: *result,
                            bits: 1,
                        };
                        selected.insert(*result);
                    }
                }
                for (block, term) in body.blocks.iter_mut().zip(&mut body.terminators) {
                    if let Terminator::Branch { condition, yes, .. } = *term
                        && selected.contains(&condition)
                    {
                        *term = Terminator::Jump(yes);
                        block.decision = false;
                    }
                }
            }
        }
        let deps = normal::FastReach::with_visit(
            &module,
            FuncId(0),
            |_, _, _| {},
            |_| {},
            |reach| {
                reach
                    .external_functions()
                    .map(|f| &ids[f.index()])
                    .collect::<Vec<_>>()
            },
        );
        for dep in deps {
            if let Some((id, _)) = serving.units.get_key_value(dep) {
                pending.push(id);
            } else if let Some(&address) = serving.addresses.get(dep) {
                addresses.insert(dep.clone(), address);
            }
        }
        let mut rename = BTreeSet::new();
        for (f, original) in module.functions.iter().zip(&ids) {
            if f.body.is_some() || changed.contains(original) {
                rename.insert(f.instance.index());
            }
        }
        for &row in &rename {
            module.instances[row]
                .definition
                .item_mut()
                .name
                .insert_str(0, "$class_install$");
        }
        let revisions: BTreeMap<_, _> = revisions
            .into_iter()
            .map(|(f, revision)| {
                (
                    module.identity(module.functions[f.index()].instance),
                    revision,
                )
            })
            .collect();
        let (encoded, annex, mut module) =
            normal::prepare_assembly(&module, FuncId(0), &map.positions());
        // Revision roots are emission metadata. Reidentify by the canonical
        // function's instance after normalizing the selected branches.
        for row in 0..module.functions.len() {
            let f = FuncId(row as u32);
            let name = module.identity(module.functions[row].instance);
            if let Some(revision) = revisions.get(&name) {
                if let Some(&address) = serving.addresses.get(revision.identity()) {
                    addresses.insert(revision.identity().clone(), address);
                }
                module.descriptor_revisions.insert(f, revision.clone());
            }
        }
        module
            .bind_constants(|path| {
                unit.values
                    .iter()
                    .find(|(p, _)| p == path)
                    .map(|(_, v)| (**v).clone())
            })
            .map_err(|path| NativeStop::Module(format!("missing class Install constant {path}")))?;
        let annex_bytes = annex.encode();
        let code = BodyRef::loose(
            ObjectRef {
                hash: encoded.hash(),
                len: encoded.bytes.len() as u64,
            },
            ObjectRef {
                hash: annex.hash(),
                len: annex_bytes.len() as u64,
            },
        );
        addresses.insert(private_id.clone(), serving.addresses[id]);
        out.units.insert(
            private_id,
            AssemblyUnit {
                code,
                module: AdmittedModule::owned(module),
                annex: Arc::new(annex),
                values: unit.values.clone(),
                builtins: unit.builtins.clone(),
                dependencies: Vec::new(),
            },
        );
    }
    Ok(private(main))
}

/// A direct call or a call through the factory descriptor reaches this
/// implementation in the private projection. Keep the factory's exact ABI.
fn refuse_factory(module: &mut Module, row: usize) {
    use hirsel_core_ir::{
        AddressBase, AddressId, AddressInfo, Block, Body, PlaceTy, PoolRange, RaiseCause, Scalar,
        SeqWord, SlotId, Static, StaticId, Step, TypeId, ValueId,
    };
    use hirsel_core_layout::{Carried, Field, FieldTy, Repr, Shape};
    let text = b"ClassInstallCallsServingFactory";
    let data = StaticId(module.statics.len() as u32);
    module.statics.push(Static::Bytes {
        align: 1,
        bytes: text.to_vec(),
    });
    let string = TypeId(module.types.len() as u32);
    module.types.push(Arc::new(Shape {
        name: "$class_install_failure".into(),
        repr: Repr::Own,
        carried: Carried::Address,
        body: hirsel_core_layout::Body::Record(vec![Field {
            name: "text".into(),
            ty: FieldTy::Seq(Box::new(FieldTy::Scalar(Scalar::U8))),
        }]),
        presentation: Default::default(),
        finalizer: None,
        clone: None,
        codec: None,
        key_codec: None,
        held: None,
        send: true,
        grant: 0,
    }));
    let old = module.functions[row].body.take().unwrap();
    let mut body = Body::default();
    let params = old.blocks[0].params.get(&old.pools.values).unwrap();
    body.values
        .extend(params.iter().map(|p| old.values[p.index()]));
    let params = PoolRange::push(
        &mut body.pools.values,
        (0..params.len()).map(|i| ValueId(i as u32)),
    );
    let slot = SlotId(0);
    body.slots.push(PlaceTy::Declared(string));
    body.insts.push(Inst::StorageLive { slot });
    // A failure message may outlive the helper call. StaticString pins the
    // image's literals with the same ownership as an ordinary Hirsel fail.
    let mut value = |ty| {
        let v = ValueId(body.values.len() as u32);
        body.values.push(ty);
        v
    };
    let literal = value(SeqWord::Data.ty());
    let len = value(SeqWord::Len.ty());
    let data_ptr = value(SeqWord::Data.ty());
    let cap = value(SeqWord::Cap.ty());
    body.insts.push(Inst::ReadStatic {
        result: literal,
        data,
    });
    body.insts.push(Inst::Const {
        result: len,
        bits: text.len() as u64,
    });
    let op = hirsel_core_ir::RtOp::StaticString;
    let signature = hirsel_core_ir::SigId(module.signatures.len() as u32);
    module.signatures.push(op.signature());
    body.calls.push(hirsel_core_ir::CallSite {
        callee: Callee::Runtime(op),
        signature,
        args: PoolRange::push(
            &mut body.pools.args,
            [
                hirsel_core_ir::Arg::Value(literal),
                hirsel_core_ir::Arg::Value(len),
            ],
        ),
        results: PoolRange::push(&mut body.pools.values, [data_ptr, cap]),
        fail: None,
        cold: false,
    });
    body.insts.push(Inst::Call {
        call: hirsel_core_ir::CallId(0),
    });
    for (word, v) in [
        (SeqWord::Data, data_ptr),
        (SeqWord::Len, len),
        (SeqWord::Cap, cap),
    ] {
        let address = AddressId(body.addresses.len() as u32);
        body.addresses.push(AddressInfo {
            base: AddressBase::Slot(slot),
            steps: PoolRange::push(&mut body.pools.steps, [Step::Field(0), Step::Seq(word)]),
            ty: PlaceTy::Value(word.ty()),
        });
        body.insts.push(Inst::Address {
            address,
            fail: None,
        });
        body.insts.push(Inst::Store { address, value: v });
    }
    let whole = AddressId(body.addresses.len() as u32);
    body.addresses.push(AddressInfo {
        base: AddressBase::Slot(slot),
        steps: PoolRange::EMPTY,
        ty: PlaceTy::Declared(string),
    });
    body.insts.push(Inst::Address {
        address: whole,
        fail: None,
    });
    body.blocks.push(Block {
        params,
        insts: PoolRange::new(0, body.insts.len() as u32),
        anchor: None,
        decision: false,
    });
    body.inst_anchors.resize(body.insts.len(), None);
    body.terminators.push(Terminator::Raise {
        cause: RaiseCause::Fail(whole),
        cleanup: None,
    });
    module.functions[row].body = Some(body);
}

pub(super) fn serving_recipe_from_root(
    root: ContentHash,
    recipe: &Recipe,
    placement: &wire::Placement,
    module: &Module,
    annex: &Annex,
    budget: &Debit<'_>,
) -> Result<hirsel_mod::ServingRecipe, AdmissionError> {
    let descriptors = crate::placement::from_root(
        module,
        FuncId(0),
        |p| recipe.toolchain.binary_search(p).is_ok(),
        budget,
    )?
    .ok_or(AdmissionError::Binding("missing placement in Serve entry"))?;
    let pin = |descriptor: &crate::placement::Descriptor<'_>, address| {
        budget.allocation::<u8>(descriptor.name.len())?;
        Ok::<_, AdmissionError>(hirsel_mod::PinnedDescriptor {
            identity: descriptor.name.to_vec(),
            revision: hirsel_core_ir::code_revision(address),
        })
    };
    let main = recipe.serve().expect("checked Serve member");
    let parameters = annex
        .1
        .as_deref()
        .ok_or(AdmissionError::Binding("missing startup declaration"))?;
    // Placement admission requires the factory and Serve to have the same closed
    // callable type. Keep its PROG-9 header, with the original Serve definition.
    let header = descriptors[2]
        .name
        .strip_prefix(&[hirsel_core_ids::CODE_IDENTITY_VERSION])
        .and_then(|name| {
            name.strip_prefix(
                placement
                    .factory
                    .identity
                    .definition
                    .definition_identity()
                    .as_bytes(),
            )
        })
        .filter(|header| header.starts_with(b"("))
        .ok_or(AdmissionError::Binding(
            "invalid serving factory descriptor",
        ))?;
    let flags = header
        .iter()
        .position(|&b| b == b')')
        .map(|end| &header[end + 1..])
        .and_then(|tail| {
            tail.windows(2)
                .position(|w| w == b"->")
                .map(|end| &tail[..end])
        })
        .ok_or(AdmissionError::Binding("invalid Serve callable header"))?;
    let waits = match flags {
        b"" | b"noalloc" => false,
        b"waits" | b"waits noalloc" => true,
        _ => return Err(AdmissionError::Binding("invalid Serve callable flags")),
    };
    let definition = main.identity.definition.definition_identity();
    budget.allocation::<u8>(1 + definition.len() + header.len())?;
    let mut name = vec![hirsel_core_ids::CODE_IDENTITY_VERSION];
    name.extend_from_slice(definition.as_bytes());
    name.extend_from_slice(header);
    let signature = ContentHash::of_parts(
        "hirsel.class-install-entry.v1",
        std::iter::once(main.signature.0.as_slice()).chain(
            parameters
                .iter()
                .flat_map(|p| [p.ty.as_bytes(), p.name.as_bytes()]),
        ),
    );
    let install = hirsel_mod::InstallEntry {
        member: main.identity.digest(),
        signature,
        waits,
        descriptor: hirsel_mod::PinnedDescriptor {
            identity: name,
            revision: hirsel_core_ir::code_revision(main.address),
        },
    };
    Ok(hirsel_mod::ServingRecipe {
        root,
        install,
        registration: pin(&descriptors[0], placement.registration.address)?,
        schema: hirsel_mod::Descriptor {
            identity: descriptors[1].name,
            revision: Some(&hirsel_core_ir::code_revision(placement.schema.address).0),
        }
        .schema_fingerprint()
        .expect("pinned revision"),
        factory: pin(&descriptors[2], placement.factory.address)?,
    })
}
