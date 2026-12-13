use super::*;
use hirsel_core_ir::source::SourceMap;
use hirsel_core_layout::Row;
use std::collections::HashSet;

fn share_rows(module: &mut Module, rows: &mut HashSet<Row>) {
    for row in &mut module.types {
        match rows.get(row) {
            Some(held) => *row = held.clone(),
            None => {
                rows.insert(row.clone());
            }
        }
    }
}

impl UnitModule {
    fn decode_body(bytes: &[u8], values: &crate::instances::Bindings) -> Module {
        let mut module = normal::assembly_module(bytes);
        crate::instances::bind_values(&mut module, values.as_deref().unwrap_or_default());
        module
    }

    pub(super) fn into_bound(self, annex: &Annex, identity: &Identity) -> Module {
        let mut module = match self {
            Self::Decoded(module) => return *module,
            Self::Encoded(code, values) => Self::decode_body(&code.bytes(), &values),
            Self::Admitted(body) => match Arc::try_unwrap(body) {
                Ok(body) => body.into_module(),
                Err(body) => body.decode_fresh(),
            },
        };
        let symbol = hirsel_core_ir::symbol(identity.digest());
        bind_module(&mut module, annex, Some(&symbol));
        module
    }

    /// Decode an encoded unit in place. Units hold most of their rows in
    /// common: each decoded row equal to one in `rows` is that one, and each
    /// other is added to `rows`.
    pub(super) fn decode(&mut self, rows: &mut HashSet<Row>) {
        let mut module = match self {
            Self::Decoded(_) => return,
            Self::Encoded(code, values) => Self::decode_body(&code.bytes(), values),
            Self::Admitted(body) => body.decode_fresh(),
        };
        share_rows(&mut module, rows);
        *self = Self::Decoded(Box::new(module));
    }
}

impl Unit {
    pub(in crate::native) fn pack(&self) -> Option<u32> {
        self.code.pack
    }

    /// Inspect a unit for std selection without retaining its decoded body.
    pub(in crate::native) fn unbound(&self) -> Cow<'_, Module> {
        match &self.module {
            UnitModule::Decoded(module) => Cow::Borrowed(module),
            UnitModule::Encoded(code, values) => {
                Cow::Owned(UnitModule::decode_body(&code.bytes(), values))
            }
            UnitModule::Admitted(body) => Cow::Owned(body.decode_fresh()),
        }
    }

    pub(in crate::native) fn decode(&mut self, rows: &mut HashSet<Row>) {
        self.module.decode(rows);
    }

    /// Take the bound Core module, sharing its type rows with the others in
    /// the same release unit.
    pub(in crate::native) fn into_bound(
        self,
        identity: &Identity,
        rows: &mut HashSet<Row>,
    ) -> Module {
        let mut module = self.module.into_bound(&self.annex, identity);
        share_rows(&mut module, rows);
        module
    }

    /// Move the std unit's module and bind its sites by absolute position.
    pub(in crate::native) fn into_unrelocated(
        mut self,
        rows: &mut HashSet<Row>,
    ) -> (Module, Arc<Annex>) {
        self.decode(rows);
        let UnitModule::Decoded(mut module) = self.module else {
            unreachable!("the std unit is decoded");
        };
        bind_module(&mut module, &self.annex, None);
        (*module, self.annex)
    }

    /// The unit's annex.
    pub(in crate::native) fn annex(&self) -> &Annex {
        &self.annex
    }

    /// The owner of the unit's private callable variants, including the values
    /// bound to its body's computed constant slots.
    pub(in crate::native) fn owner(&self) -> io::Result<ContentHash> {
        let body = (self.code.body.hash, self.code.annex.hash, &self.builtins);
        match &self.values {
            None => key("hirsel.recipe-release-body.v1", &body),
            Some(values) => key("hirsel.recipe-release-body.v2", &(body, values)),
        }
    }
}

/// Private disk custody between walking a whole installation and optimizing
/// individual modules. Only the module being lowered needs its source annexes.
#[derive(Clone)]
pub(in crate::native) struct StagedStdUnit {
    body: super::super::object_product::LinkRange,
    annex: super::super::object_product::LinkRange,
    code: BodyRef,
    functions: usize,
    builtins: Vec<u32>,
    values: crate::instances::Bindings,
    pub(in crate::native) owner: ContentHash,
    pub(in crate::native) files: Vec<Arc<str>>,
}

impl StagedStdUnit {
    pub(in crate::native) fn load(self) -> io::Result<Unit> {
        let bytes = self.annex.read()?;
        let annex = Annex::read_frame(
            &bytes,
            self.functions,
            &crate::code_admission::limits::local_budget().debit(),
        )
        .map_err(io::Error::other)?;
        Ok(Unit {
            code: self.code,
            module: UnitModule::Encoded(
                Arc::<[u8]>::from(self.body.read()?).into(),
                self.values.clone(),
            ),
            values: self.values,
            annex: Arc::new(annex),
            builtins: self.builtins,
            memo: None,
            coverage: None,
        })
    }
}

/// Prepare a release std unit from the same canonical body and computed
/// constant bindings as a program's release publication.
pub(in crate::native) fn prepare_std_unit(
    instance: &crate::instances::InstanceBody,
    sources: &hirsel_core_ir::source::SourcePositions<'_>,
    spool: &super::super::object_product::Spool,
) -> io::Result<StagedStdUnit> {
    let annex = instance.annex(sources)?;
    let body = ObjectRef {
        hash: instance.body,
        len: instance.code.len() as u64,
    };
    let bytes = annex.encode();
    let code = BodyRef::loose(
        body,
        ObjectRef {
            hash: ObjectKind::Annex.hash(&bytes),
            len: bytes.len() as u64,
        },
    );
    let body_bytes = instance.code.bytes();
    let unit = Unit {
        code,
        module: UnitModule::Encoded(instance.code.clone(), instance.values.clone()),
        values: instance.values.clone(),
        annex: Arc::new(annex),
        builtins: instance_builtins(&instance.slots, instance.signatures.slots.len()),
        memo: None,
        coverage: None,
    };
    Ok(StagedStdUnit {
        owner: unit.owner()?,
        functions: unit.annex.0.len(),
        files: unit
            .annex
            .sites()
            .map(|s| s.file.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect(),
        code,
        body: spool.put(&body_bytes, crate::store::checksum(&body_bytes))?,
        annex: spool.put(&bytes, crate::store::checksum(&bytes))?,
        builtins: unit.builtins,
        values: unit.values,
    })
}

pub(super) fn instance_builtins(slots: &[Identity], external: usize) -> Vec<u32> {
    // The normal form puts external call slots (one signature each) first.
    // A checked wrapper can have a name in the builtin table too.
    slots[external..]
        .iter()
        .filter_map(|identity| builtin_semantics_number(&identity.definition))
        .collect()
}

/// A reached instance's unit, as a recipe names its body and annex.
pub(super) fn prepare_unit(
    original: &Module,
    function: FuncId,
    sources: &hirsel_core_ir::source::SourcePositions<'_>,
) -> Unit {
    let (body, annex, module) = normal::prepare_assembly(original, function, sources);
    unit(body, annex, module)
}

fn unit(body: normal::EncodedBody, annex: Annex, module: Module) -> Unit {
    let builtins = body
        .slots
        .iter()
        .filter_map(|slot| match slot {
            normal::Slot::Builtin(definition) => builtin_semantics_number(definition),
            normal::Slot::External(_) => None,
        })
        .collect();
    let annex_bytes = annex.encode();
    let code = BodyRef::loose(
        ObjectRef {
            hash: ObjectKind::Body.hash(&body.bytes),
            len: body.bytes.len() as u64,
        },
        ObjectRef {
            hash: ObjectKind::Annex.hash(&annex_bytes),
            len: annex_bytes.len() as u64,
        },
    );
    Unit {
        code,
        module: UnitModule::Decoded(Box::new(module)),
        values: None,
        annex: Arc::new(annex),
        builtins,
        memo: None,
        coverage: None,
    }
}

impl Publication {
    pub(super) fn from_closure(
        (root, recipe_len, decoded_bytes): (ContentHash, u64, u64),
        recipe: Recipe,
        link_archives: LinkArchives,
        export: &crate::code_admission::ExportClosure<()>,
        source: Arc<crate::code_admission::BodySource>,
    ) -> Result<Self, AdmissionError> {
        let entry = &recipe.serve().expect("verified main").identity;
        let units = export
            .units
            .iter()
            .map(|(identity, unit)| {
                let values: crate::instances::Bindings = (!unit.values.is_empty()).then(|| {
                    unit.values
                        .iter()
                        .map(|(path, v)| (path.clone(), v.as_ref().clone()))
                        .collect()
                });
                let module = if identity == entry {
                    let mut module = source.read_module(&unit.code)?;
                    crate::instances::bind_values(
                        &mut module,
                        values.as_deref().unwrap_or_default(),
                    );
                    UnitModule::Decoded(Box::new(module))
                } else {
                    UnitModule::Admitted(Arc::new(crate::code_admission::AdmittedModule::new(
                        Arc::clone(&source),
                        unit.code,
                        unit.values.clone(),
                    )))
                };
                Ok((
                    identity.clone(),
                    Unit {
                        code: unit.code,
                        module,
                        values,
                        annex: Arc::clone(unit.annex.shared()),
                        builtins: unit.builtins.clone(),
                        memo: None,
                        coverage: None,
                    },
                ))
            })
            .collect::<Result<_, AdmissionError>>()?;
        Ok(Self {
            root,
            recipe_len,
            decoded_bytes,
            recipe,
            units,
            memos: BTreeMap::new(),
            index: None,
            addresses: export.addresses.clone(),
            link_archives,
        })
    }

    /// The options the recipe's launch fixes over `options`, and its entry's
    /// declaration.
    pub(super) fn launch(
        &self,
        options: &NativeOptions,
    ) -> Result<(NativeOptions, EntryDecl), NativeStop> {
        let annex = &self.units[&self
            .recipe
            .serve()
            .expect("a checked recipe has main")
            .identity]
            .annex;
        let parameters = annex
            .1
            .as_deref()
            .ok_or_else(|| NativeStop::Entry("recipe entry has no startup parameters".into()))?;
        let error = annex
            .2
            .as_deref()
            .map(crate::entry_show::ErrorShown::decode)
            .transpose()
            .map_err(|e| NativeStop::Entry(e.into()))?;
        launch_options(&self.recipe, parameters, error, options)
    }

    pub(super) fn describe(&self) -> Result<Vec<u8>, NativeStop> {
        let mut units = self
            .units
            .iter()
            .map(|(identity, unit)| {
                let module = match &unit.module {
                    UnitModule::Decoded(module) => Cow::Borrowed(module.as_ref()),
                    UnitModule::Encoded(..) | UnitModule::Admitted(_) => {
                        Cow::Owned(unit.module.clone().into_bound(&unit.annex, identity))
                    }
                };
                Ok((identity, module, FuncId(0)))
            })
            .collect::<Result<Vec<_>, NativeStop>>()?;
        if let Some(index) = &self.index {
            for (identity, (_, memo)) in &self.memos {
                units.push((
                    identity,
                    Cow::Owned(index.module(identity, memo)?),
                    FuncId(0),
                ));
            }
        }
        archive::describe(
            units,
            &self
                .recipe
                .serve()
                .expect("a checked recipe has main")
                .identity,
            &self.recipe.launch,
            self.addresses.iter().map(|(identity, &address)| {
                (identity.digest(), hirsel_core_ir::code_revision(address))
            }),
        )
    }
}

/// Each source file's digest: its path, its text and its annex points, all
/// a site resolved in it reads. Not the file's own digest, which only the
/// recipe's source row holds.
pub(super) fn file_digests(map: &SourceMap) -> io::Result<Vec<ContentHash>> {
    map.files
        .iter()
        .map(|file| {
            key(
                "hirsel.recipe-unit-file.v2",
                &(&file.path, &file.text, map.points.get(&file.path)),
            )
        })
        .collect()
}

/// A unit's memo key: every input of its preparation. The instance's
/// identity and its definition's record fix its module, as they key its
/// instance object; its body hash fixes the normal body; and its anchored
/// items' bindings, with the digests of their files, fix every site its
/// annex resolves. The entry, whose annex also takes the startup names, is
/// never memoized.
pub(super) fn memo_key(
    identity: &Identity,
    instance: crate::instances::InstanceMeta<'_>,
    anchored: &[DefPath],
    map: &SourceMap,
    files: &[ContentHash],
) -> io::Result<ContentHash> {
    let positions = anchored
        .iter()
        .map(|item| {
            let binding = map.items.get(item);
            (
                item,
                binding.map(|binding| (files[binding.file as usize], binding.file_offset)),
            )
        })
        .collect::<Vec<_>>();
    key(
        "hirsel.recipe-unit.v1",
        &(
            identity,
            instance.record,
            instance.body,
            &instance.signatures.values,
            instance.function.0,
            positions,
        ),
    )
}

impl Memos {
    /// The bound module of the unit `identity` whose memo is `memo`, decoded
    /// from its stored body and annex as its preparation made it. Its items
    /// are bound in the source map as its memo's (`bind_annexes`).
    pub(super) fn module(&self, identity: &Identity, memo: &Memo) -> Result<Module, NativeStop> {
        use std::io::Read;
        let read = |kind: ObjectKind, (hash, len): (ContentHash, u64)| {
            let mut bytes = Vec::new();
            self.code.open(kind, hash)?.read_to_end(&mut bytes)?;
            if bytes.len() as u64 != len || kind.hash(&bytes) != hash {
                return Err(NativeStop::Link(format!(
                    "a memoized unit's stored code changed: {}",
                    identity.definition
                )));
            }
            Ok(bytes)
        };
        let refused = |error| {
            NativeStop::Link(format!(
                "a memoized unit's stored code does not decode: {}: {error:?}",
                identity.definition
            ))
        };
        let body = read(ObjectKind::Body, memo.body)?;
        let mut module = normal::decode(
            &body,
            &crate::code_admission::limits::local_budget().debit(),
        )
        .map_err(refused)?
        .module;
        let annex = Annex::decode(
            &read(ObjectKind::Annex, memo.annex)?,
            &module,
            &crate::code_admission::limits::local_budget().debit(),
        )
        .map_err(refused)?;
        crate::instances::bind_values(&mut module, &memo.values);
        let symbol = hirsel_core_ir::symbol(identity.digest());
        bind_module(&mut module, &annex, Some(&symbol));
        Ok(module)
    }

    /// The unit index of `entry`'s publications under `options`, read from `options`' store:
    /// none for an optimised LLVM build, whose units a separately lowered std takes, or a coverage
    /// build. Its key names no code store: a memo is taken only while `code` holds its body and
    /// annex, and its module is read back under its hash.
    pub(super) fn open(
        options: &NativeOptions,
        entry: &Identity,
        code: &CodeStore,
    ) -> Result<Option<Self>, NativeStop> {
        // A coverage build reads each unit's decisions off its body.
        if matches!(options.backend, Backend::Llvm) && options.codegen.optimized()
            || options.coverage.is_some()
        {
            return Ok(None);
        }
        let key = key("hirsel.recipe-unit-index.v3", &(options.compiler.0, entry))?;
        let records = Store::cas(&options.cas)?;
        let read = records
            .get_shared(key)?
            .and_then(|bytes| crate::decode::<UnitIndex>(bytes.as_ref()))
            .filter(|index| index.schema == UNIT_INDEX_SCHEMA)
            .unwrap_or_default();
        Ok(Some(Self {
            key,
            read,
            records,
            code: code.clone(),
        }))
    }
}
