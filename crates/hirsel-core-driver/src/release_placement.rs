//! The private activation is checked CoreIR. It and the specialized Runner
//! functions it calls are published with the ordinary Serve closure.
use super::*;
use crate::program_exports::PlaceSelection;
use hirsel_core_ir::release_recipe::{MemberBinding, Placement};

impl CheckProduct {
    pub(super) fn placement_binding(
        &self,
        selection: &PlaceSelection,
        serve: &BTreeMap<Identity, ContentHash>,
    ) -> Result<Placement, NativeStop> {
        let activation = &self.pack_exports[&selection.registration];
        let module = &activation.module;
        let id = |func: FuncId| module.identity(module.functions[func.index()].instance);
        let private = id(activation.adapter);
        let binding = |identity: Identity| -> Result<MemberBinding, NativeStop> {
            let address = serve.get(&identity).copied().ok_or_else(|| {
                NativeStop::Entry(format!(
                    "Serve does not reach its checked member {}",
                    identity.definition
                ))
            })?;
            Ok(MemberBinding { identity, address })
        };
        let schema = &self
            .pack_schema
            .as_ref()
            .expect("checked placement schema")
            .0
            .identity;
        Ok(Placement {
            registration: binding(id(activation.root))?,
            factory: binding(Identity::plain(selection.factory.definition.clone()))?,
            schema: binding(schema.clone())?,
            activation: binding(private)?,
        })
    }
}
