//! A Packed image's grant-free Describe runs its admitted Serve entry with
//! Describe launch metadata. The packed machine code contains only the
//! registration and factory, so this launch evaluates the retained CoreIR.
use super::*;
use crate::code_admission::AdmittedModule;
use crate::test_eval::Evaluated;
use hirsel_core_eval::{EntryObservations, Nans, Outcome};
use hirsel_core_ids::launch::Metadata;
use hirsel_core_layout::{Layout, case_of};

impl VerifiedRelease {
    /// Run the admitted Serve entry's Describe branch. The caller supplies the
    /// identity of the Packed image it checked against this release.
    pub fn describe_packed(mut self, launch: &Metadata) -> Result<Evaluated, NativeStop> {
        let (export_index, entry) = self
            .recipe()
            .exports
            .iter()
            .enumerate()
            .find(|(_, export)| export.is_serve())
            .expect("verified Serve");
        let entry = entry.identity.clone();
        let (body, annex) = self.serve_body();
        let decl = EntryDecl {
            exit: true,
            parameters: annex
                .1
                .clone()
                .ok_or_else(|| NativeStop::Entry("Serve lacks startup parameters".into()))?,
            error: None,
        };
        let (abi, _) =
            crate::native::bound_entry_abi(&decl, &entry.definition, &body.module, FuncId(0))
                .map_err(NativeStop::Entry)?;
        let Layout::Fixed(layout) = abi.recipe.layout else {
            return Err(NativeStop::Entry("Serve result has no fixed layout".into()));
        };
        let (Some(tag), Some(exit)) = (layout.tag, abi.exit_offset) else {
            return Err(NativeStop::Entry(
                "Serve must return Result[(), Exit]".into(),
            ));
        };
        let limit = self.recipe().launch.root_limit;
        let export = self.project(export_index, true, AdmittedModule::retain_packed_bytes);
        drop(self);
        let revisions = export
            .addresses
            .iter()
            .map(|(identity, address)| (identity.digest(), hirsel_core_ir::code_revision(*address)))
            .collect();
        let mut join = hirsel_core_materialize::Join::new(&entry);
        for (identity, unit) in export.units {
            join.add(&identity, Cow::Owned(unit.module.into_module()), FuncId(0))
                .map_err(NativeStop::Entry)?;
        }
        let (module, function) = join.finish().map_err(NativeStop::Entry)?;
        let mut result = vec![0; layout.size as usize];
        let grants = vec![0; decl.parameters.len()];
        let (report, _) = hirsel_core_eval::run_entry_with_grants(
            &module,
            function,
            &grants,
            limit,
            Nans::Canonical,
            Some(&mut result),
            u64::MAX,
            &revisions,
            EntryObservations {
                events: false,
                cleanup_trace: false,
            },
            &[],
            Some(launch),
            None,
            None,
            None,
        );
        let mut stderr = report.stderr;
        let status = match report.outcome {
            Outcome::Returned(_) => {
                let mut word = [0; 8];
                let width = tag.width as usize;
                let at = tag.offset as usize;
                word[..width].copy_from_slice(&result[at..at + width]);
                if case_of(&tag, u64::from_le_bytes(word)) == 0 {
                    0
                } else {
                    match result[exit as usize] {
                        status @ 1..=100 => i32::from(status),
                        _ => 1,
                    }
                }
            }
            Outcome::Failed(_) => {
                for head in report.heads {
                    stderr.extend_from_slice(head.as_bytes());
                    stderr.push(b'\n');
                }
                101
            }
            Outcome::Stopped(_) => 102,
        };
        Ok(Evaluated {
            status,
            stdout: report.stdout,
            stderr,
            timed_out: false,
            wall_time: std::time::Duration::ZERO,
            outcome_record: None,
        })
    }
}
