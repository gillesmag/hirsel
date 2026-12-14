use super::NativeOptions;
use crate::prelude::*;
use crate::publication_proof::{Variant, VariantEvidence};
use hirsel_core_ids::ContentHash;
use hirsel_pkg::root_evidence::{Inputs, RootEvidence, Submission};
use sha2::{Digest, Sha256};
use std::io;

pub trait VariantPublishVariant {
    /// Publish *this* product: neither a customer recipe nor a receipt from another
    /// source of the same recipe may supply the template hash.
    fn publish(
        &self,
        gate: &VariantEvidence,
        tree: &Submission<'_>,
        options: &NativeOptions,
        code: &crate::code_store::CodeStore,
        n_place: u64,
        approved: &[[u8; 32]],
    ) -> io::Result<(ContentHash, RootEvidence)>;
}

impl VariantPublishVariant for Variant {
    fn publish(
        &self,
        gate: &VariantEvidence,
        tree: &Submission<'_>,
        options: &NativeOptions,
        code: &crate::code_store::CodeStore,
        n_place: u64,
        approved: &[[u8; 32]],
    ) -> io::Result<(ContentHash, RootEvidence)> {
        let production = &self.evidence;
        if production.tests
            || !gate.tests
            || production.tree != tree.tree()
            || production.tree != gate.tree
            || production.entry != gate.entry
            || self.product.compiler != gate.compiler
            || self.product.compiler != options.compiler
            || options.observed.is_none()
        {
            return Err(io::Error::other(
                "publication build and gate identities disagree",
            ));
        }
        // This producer issues receipts for child templates only. A root Hub may
        // publish a ChildCall binding through ordinary release publication, never here.
        if !options.child_calls.is_empty() {
            return Err(io::Error::other(
                "a child template cannot request ChildCall",
            ));
        }
        let rows = production.pin_rows(gate, approved)?;
        let reached = self.product.reachable_recipe(&production.entry, options)?;
        let (root, recipe) = self
            .product
            .publish_recipe(&production.entry, &reached, options, code, n_place)
            .map_err(io::Error::other)?;
        if !recipe.serve().is_some_and(|export| {
            matches!(
                export.role,
                hirsel_core_ir::release_recipe::Role::Serve(
                    hirsel_core_ir::release_recipe::Serve::Place(_)
                )
            )
        }) {
            return Err(io::Error::other("publication is not a serving Place"));
        }
        let options_hash = Sha256::digest(super::native_tuple(options)?).into();
        let inputs = Inputs::from_build(
            production.tree,
            tree.lock(),
            &production.graph,
            &gate.graph,
            &options.target,
            options_hash,
            root.0,
            &self.product.compiler.0.0,
        )
        .map_err(io::Error::other)?;
        let evidence = RootEvidence { inputs, rows };
        evidence
            .check_inputs(&evidence.inputs, tree.lock())
            .map_err(io::Error::other)?;
        evidence.encode().map_err(io::Error::other)?;
        Ok((root, evidence))
    }
}
