//! A development instance with neither a prior nor a stored record: compiled
//! from its materialized body and published as its record, on whichever
//! thread of the jobs pool takes it.
use super::*;

/// What [`CheckProduct::emit_record`] made of an instance: its object, the
/// bare and debug blobs it was published as, its cleanup definitions and its
/// module's items.
pub(super) type Emitted = (
    hirsel_core_ir::source::NativeObject,
    Bare,
    Option<Bare>,
    glue::Definitions,
    Vec<DefPath>,
);

impl CheckProduct {
    /// Compile `instance` of `materialized` and publish its record in the
    /// store `records` keeps it in.
    pub(super) fn emit_record(
        &self,
        instance: &Identity,
        materialized: &crate::instances::InstanceSet,
        records: &crate::instances::Records,
        names: &[std::sync::OnceLock<String>],
        options: &NativeOptions,
    ) -> Result<Emitted, NativeStop> {
        let (object_key, location) = materialized.keys[instance];
        let store = records.store(location);
        let materialized_body = materialized.get(instance);
        let module = materialized_body.transient_ir()?;
        let symbols = materialized.link_symbols(instance, &module, names);
        let mut glue =
            glue::Stored::new(store, records.digest, options::optimized(options, instance));
        let empty = Default::default();
        let imports = materialized.view_imports.get(instance).unwrap_or(&empty);
        let object = emit_bound(
            &module,
            (symbols, imports),
            options,
            object_key,
            instance,
            &mut glue,
            self.reach(options)?,
        )
        .map_err(|message| NativeStop::Emit {
            definition: instance.definition.clone(),
            message,
        })?;
        let fields = &materialized.fields[instance];
        let record = crate::native_object::Instance {
            schema: crate::native_object::INSTANCE_SCHEMA,
            identity: instance.clone(),
            own: fields.own,
            body: materialized_body.body,
            pass: Arc::clone(&materialized_body.pass),
            env: records.digest,
            object: Default::default(),
            debug: None,
            definitions: glue.definitions.clone(),
            children: fields.children.clone(),
            slots: materialized_body.slots.clone(),
            signatures: materialized_body.signatures.clone(),
            adapters: materialized_body.adapters.clone(),
            described: materialized_body.described.clone(),
            items: module.items.clone(),
            closures: fields.closures.clone(),
        };
        let (bare, debug) = records.offer(store, object_key, &object, record)?;
        self.shared.recorded(instance);
        Ok((object, bare, debug, glue.definitions, module.items.clone()))
    }
}
