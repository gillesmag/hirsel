//! Native sites bind stable item identities to this request's source snapshot.
use super::*;
use crate::native::NativeOptions;
use crate::prelude::*;
pub use crate::source_rows::SourceRow;
use hirsel_core_ir::source::SourceMap;

pub trait NativeSourcesProduct {
    /// Link the development objects, rebuilding any whose stored bytes fail
    /// verification. Each pass verifies its inputs and contributes to the work counters.
    fn build_objects(
        &self,
        entry: &DefPath,
        reached: &mut crate::native::ReachedObjects<'_>,
        options: &NativeOptions,
    ) -> Result<BuildProduct, NativeStop>;
}

pub(crate) trait NativeSourcesSteps {
    fn build_with_sources(
        &self,
        entry: &DefPath,
        options: &NativeOptions,
    ) -> Result<(BuildProduct, SourceMap), NativeStop>;

    fn build_objects_inner(
        &self,
        entry: &DefPath,
        reached: &mut crate::native::ReachedObjects<'_>,
        options: &NativeOptions,
        out_sources: Option<&mut Option<SourceMap>>,
    ) -> Result<BuildProduct, NativeStop>;
}

impl NativeSourcesProduct for CheckProduct {
    fn build_objects(
        &self,
        entry: &DefPath,
        reached: &mut crate::native::ReachedObjects<'_>,
        options: &NativeOptions,
    ) -> Result<BuildProduct, NativeStop> {
        self.build_objects_inner(entry, reached, options, None)
    }
}

impl NativeSourcesSteps for CheckProduct {
    fn build_with_sources(
        &self,
        entry: &DefPath,
        options: &NativeOptions,
    ) -> Result<(BuildProduct, SourceMap), NativeStop> {
        let mut reached = self.reachable_objects(entry, options)?;
        let mut sources = None;
        let product = self.build_objects_inner(entry, &mut reached, options, Some(&mut sources))?;
        Ok((product, sources.unwrap_or_default()))
    }

    fn build_objects_inner(
        &self,
        entry: &DefPath,
        reached: &mut crate::native::ReachedObjects<'_>,
        options: &NativeOptions,
        mut out_sources: Option<&mut Option<SourceMap>>,
    ) -> Result<BuildProduct, NativeStop> {
        self.walk_program_exports(entry, reached, options, |_, _, _| Ok(()))?;
        let options = &options.with_bound_exec()?;
        let mut refused = BTreeSet::new();
        let mut rebuild = BTreeSet::new();
        let mut compiled = 0;
        let mut work = crate::reach::ReachCounters::default();
        let mut linked = self.build_once(
            entry,
            reached,
            options,
            &rebuild,
            out_sources.as_deref_mut(),
        )?;
        loop {
            match linked {
                crate::native::Linked::Built(mut product) => {
                    product.compiled += compiled;
                    let reach = &mut product.reach;
                    reach.expanded += work.expanded;
                    reach.instance_path += work.instance_path;
                    reach.objects_verified += work.objects_verified;
                    reach.objects_refused = refused.len() as u64;
                    return Ok(product);
                }
                crate::native::Linked::Damaged(instances, before, counters) => {
                    compiled += before;
                    work.expanded += counters.expanded;
                    work.instance_path += counters.instance_path;
                    work.objects_verified += counters.objects_verified;
                    let instances: BTreeSet<_> = instances.into_iter().collect();
                    for instance in &instances {
                        if !refused.insert(instance.clone()) {
                            return Err(NativeStop::Link(format!(
                                "rebuilt object of {} failed its check",
                                instance.definition
                            )));
                        }
                    }
                    rebuild = instances;
                    let mut again = self.reachable_rebuilding(entry, options, &rebuild, false)?;
                    linked = self.build_once(
                        entry,
                        &mut again,
                        options,
                        &rebuild,
                        out_sources.as_deref_mut(),
                    )?;
                }
            }
        }
    }
}
