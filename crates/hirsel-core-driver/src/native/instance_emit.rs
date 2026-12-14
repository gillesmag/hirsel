//! Development instances with neither a prior nor a stored record: batched per
//! worker over one Cranelift emitter and cleanup-glue cache, compiled from
//! their materialized bodies and published as their per-instance records.
use super::*;

pub(super) type Emitted = (Bare, Option<Bare>, crate::reach::Definitions, Vec<DefPath>);

/// Bound worker concurrency for per-instance codegen when a process memory
/// limit is active so dozens of simultaneous emitters, decoded modules and
/// thread stacks cannot overshoot `RLIMIT_DATA`.
pub(super) fn codegen_workers() -> usize {
    let jobs = hirsel_guard::jobs().max(1);
    match hirsel_guard::limit() {
        Some(limit) => jobs.min(((limit / (512 << 20)) as usize).max(2)),
        None => jobs,
    }
}

/// Partition missed development instances into worker batches so each worker
/// amortizes Cranelift ISA/CIE/scratch setup and cleanup-glue store lookups
/// while preserving exact instance order and parallel load balance.
fn batches<'a>(misses: &'a [&'a Identity], workers: usize) -> Vec<&'a [&'a Identity]> {
    if misses.is_empty() {
        return Vec::new();
    }
    if workers <= 1 {
        return vec![misses];
    }
    let chunk = misses.len().div_ceil(workers * 4).clamp(1, 32);
    misses.chunks(chunk).collect()
}

pub(crate) trait InstanceEmitProduct {
    /// Compile all missed development instances in worker batches and join
    /// their products in instance order.
    fn emit_record_misses(
        &self,
        misses: &[&Identity],
        materialized: &crate::instances::InstanceSet,
        records: &crate::instances::Records,
        names: &[std::sync::OnceLock<String>],
        options: &NativeOptions,
    ) -> Result<std::vec::IntoIter<Emitted>, NativeStop>;

    /// Compile a worker batch of missed instances of `materialized` and
    /// publish each instance's record in the store `records` keeps it in.
    fn emit_record_batch(
        &self,
        batch: &[&Identity],
        materialized: &crate::instances::InstanceSet,
        records: &crate::instances::Records,
        names: &[std::sync::OnceLock<String>],
        options: &NativeOptions,
        reach: Option<&std::sync::Arc<hirsel_core_ir::law::Tripwires>>,
    ) -> Result<Vec<Emitted>, NativeStop>;
}

impl InstanceEmitProduct for CheckProduct {
    fn emit_record_misses(
        &self,
        misses: &[&Identity],
        materialized: &crate::instances::InstanceSet,
        records: &crate::instances::Records,
        names: &[std::sync::OnceLock<String>],
        options: &NativeOptions,
    ) -> Result<std::vec::IntoIter<Emitted>, NativeStop> {
        let reach = self.reach(options)?;
        let workers = codegen_workers();
        let pool = hirsel_guard::Pool {
            threads: workers,
            stack: hirsel_guard::JOB_STACK,
        };
        let batches = hirsel_guard::in_order_on(pool, batches(misses, workers), |batch| {
            self.emit_record_batch(batch, materialized, records, names, options, reach)
        })?;
        self.shared.prune();
        let mut emitted = Vec::with_capacity(misses.len());
        for chunk in batches {
            emitted.extend(chunk);
        }
        Ok(emitted.into_iter())
    }

    fn emit_record_batch(
        &self,
        batch: &[&Identity],
        materialized: &crate::instances::InstanceSet,
        records: &crate::instances::Records,
        names: &[std::sync::OnceLock<String>],
        options: &NativeOptions,
        reach: Option<&std::sync::Arc<hirsel_core_ir::law::Tripwires>>,
    ) -> Result<Vec<Emitted>, NativeStop> {
        let mut emitter =
            hirsel_cranelift::core::BatchEmitter::new(&options.target, options.codegen)
                .map_err(|error| NativeStop::Entry(error.to_string()))?;
        let mut glue_cache = glue::BatchCache::default();
        let empty = Default::default();
        let mut out = Vec::with_capacity(batch.len());
        for &instance in batch {
            let (object_key, location) = materialized.keys[instance];
            let store = records.store(location);
            let materialized_body = materialized.get(instance);
            let module = materialized_body.transient_ir()?;
            let symbols = materialized.link_symbols(instance, &module, names);
            let items = module.items.clone();
            let mut glue = glue::Stored::with_batch(
                store,
                records.digest,
                options::optimized(options, instance),
                glue_cache.slot(location),
            );
            let imports = materialized.view_imports.get(instance).unwrap_or(&empty);
            let object = options::emit_cranelift_batch(
                &mut emitter,
                module.into_owned(),
                (symbols, imports),
                options,
                object_key,
                &mut glue,
                reach,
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
                slots: materialized_body.slots.to_vec(),
                signatures: (*materialized_body.signatures).clone(),
                adapters: materialized_body.adapters.to_vec(),
                described: materialized_body.described.to_vec(),
                items: items.clone(),
                closures: fields.closures.clone(),
            };
            let (bare, debug) =
                crate::remote::offer_instance(records, store, object_key, &object, record)?;
            let large = object.bytes.len() >= 1 << 18;
            drop(object);
            self.shared.recorded(instance);
            out.push((bare, debug, glue.definitions, items));
            if large || out.len().is_multiple_of(256) {
                crate::working_sets::release_unused_pages();
            }
        }
        drop(emitter);
        hirsel_cranelift::core::BatchEmitter::clear_thread_scratch();
        Ok(out)
    }
}
