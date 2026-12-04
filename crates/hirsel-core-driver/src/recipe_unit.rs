use super::*;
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
            Self::Encoded(bytes, values) => Self::decode_body(&bytes, &values),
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
            Self::Encoded(bytes, values) => Self::decode_body(bytes, values),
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
            UnitModule::Encoded(bytes, values) => {
                Cow::Owned(UnitModule::decode_body(bytes, values))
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

/// Prepare a release std unit from the same canonical body and computed
/// constant bindings as a program's release publication.
pub(in crate::native) fn prepare_std_unit(
    instance: &crate::instances::InstanceBody,
    sources: &hirsel_core_ir::source::SourcePositions<'_>,
) -> io::Result<Unit> {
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
    Ok(Unit {
        code,
        module: UnitModule::Encoded(Arc::clone(&instance.code), instance.values.clone()),
        values: instance.values.clone(),
        annex: Arc::new(annex),
        builtins: instance_builtins(instance),
        memo: None,
        coverage: None,
    })
}

pub(super) fn instance_builtins(instance: &crate::instances::InstanceBody) -> Vec<u32> {
    instance
        .slots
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
    unit(original, body, annex, module)
}

fn unit(original: &Module, body: normal::EncodedBody, annex: Annex, module: Module) -> Unit {
    let builtins = body
        .slots
        .iter()
        .map(|slot| slot.identity(original))
        .filter_map(|identity| builtin_semantics_number(&identity.definition))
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
