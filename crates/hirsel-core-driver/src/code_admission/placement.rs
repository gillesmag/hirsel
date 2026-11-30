//! Derive the placement from the descriptors passed by Serve. Only its private
//! activation adds a root to the ordinary PROG-10 group walk.
use super::*;
use hirsel_core_ir::FuncId;
use hirsel_core_ir::release_recipe::{MemberBinding, Serve};

pub(super) fn activation(
    recipe: &Recipe,
    export: &Export,
    root: MemberIndex,
    groups: &[Group],
    index: &GroupIndex,
    bodies: &[Body],
    budget: &Debit<'_>,
) -> Result<Option<(MemberIndex, MemberIndex)>, AdmissionError> {
    let Role::Serve(variant) = &export.role else {
        return Ok(None);
    };
    let toolchain = |pkg: &_| recipe.toolchain.binary_search(pkg).is_ok();
    let body = |at: MemberIndex| {
        let hash = groups[at.group].members[at.member].body;
        index.members[at.group][at.member]
            .body
            .map(|i| &bodies[i])
            .ok_or(AdmissionError::Missing(hash))
    };
    let main = body(root)?;
    let descriptors =
        crate::placement::from_root(&main.decoded.module, FuncId(0), toolchain, budget)?;
    let (binding, [registration, schema, factory]) = match (variant, descriptors) {
        (Serve::Program, None) => return Ok(None),
        (Serve::Place(_), None) => {
            return Err(AdmissionError::Binding("Program root carries a placement"));
        }
        (Serve::Program, Some(_)) => {
            return Err(AdmissionError::Binding("Place root recorded as Program"));
        }
        (Serve::Place(binding), Some(descriptors)) => (binding, descriptors),
    };

    let mismatch = || AdmissionError::Binding("Place identities differ from Serve root");
    let member = |bound: &MemberBinding| {
        let at = *index
            .addresses
            .get(&bound.address)
            .ok_or(AdmissionError::Missing(bound.address))?;
        let body = body(at)?;
        if bound.identity != body.identity {
            return Err(mismatch());
        }
        Ok((at, body))
    };
    let address = |at: MemberIndex, func: FuncId| {
        let body = body(at)?;
        if func == FuncId(0) {
            return Ok(index.members[at.group][at.member].address);
        }
        for (slot, binding) in body
            .decoded
            .slots
            .iter()
            .zip(&groups[at.group].members[at.member].slots)
        {
            budget.check()?;
            if !matches!(slot, Slot::External(f) if *f == func) {
                continue;
            }
            return match binding {
                Binding::External(address) => Ok(*address),
                Binding::Internal(i) => index.members[at.group]
                    .get(*i as usize)
                    .map(|m| m.address)
                    .ok_or_else(mismatch),
                _ => Err(mismatch()),
            };
        }
        Err(mismatch())
    };
    for (descriptor, bound) in [
        (&registration, &binding.registration),
        (&schema, &binding.schema),
        (&factory, &binding.factory),
    ] {
        if main.decoded.identity(descriptor.source, budget)? != bound.identity
            || address(root, descriptor.source)? != bound.address
        {
            return Err(mismatch());
        }
        member(bound)?;
    }
    let (_, server) = member(&binding.factory)?;
    if server.annex.3.is_none() {
        return Err(AdmissionError::Binding(
            "serving factory lacks its checked declaration",
        ));
    }
    if server.signature != main.signature
        || server.identity.definition.0.package != main.identity.definition.0.package
    {
        return Err(AdmissionError::Binding(
            "serving factory differs from the entry ABI",
        ));
    }
    let mut expected = binding.registration.identity.clone();
    expected.definition.0.name.push_str("$pack_place_bind");
    if binding.activation.identity != expected {
        return Err(mismatch());
    }
    let pinned = |identity: &Identity| -> Result<MemberIndex, AdmissionError> {
        let mut found = None;
        let serve = &main.decoded.module.functions[0];
        for inst in &serve.body.as_ref().ok_or_else(mismatch)?.insts {
            budget.check()?;
            if let hirsel_core_ir::Inst::FunctionRef { function, .. } = *inst
                && main.decoded.identity(function, budget)? == *identity
            {
                let addr = address(root, function)?;
                let at = index.addresses.get(&addr).copied().ok_or_else(mismatch)?;
                if found.replace(at).is_some() {
                    return Err(mismatch());
                }
            }
        }
        found.ok_or_else(mismatch)
    };
    let activation_row = pinned(&expected)?;
    if index.members[activation_row.group][activation_row.member].address
        != binding.activation.address
    {
        return Err(mismatch());
    }
    let factory_adapter = pinned(&crate::program_exports::adapter_identity(
        &binding.factory.identity,
    ))?;
    let wrapper = body(factory_adapter)?;
    let factory_called = wrapper.decoded.module.functions[0].body.as_ref().ok_or_else(mismatch)?
        .calls.iter().try_fold(false, |found, call| -> Result<_, AdmissionError> {
            budget.check()?;
            Ok(found || matches!(call.callee, Callee::Direct(f) if address(factory_adapter, f)? == binding.factory.address))
        })?;
    if !wrapper.decoded.module.functions[0].pack_export || !factory_called {
        return Err(mismatch());
    }
    let (at, activation) = member(&binding.activation)?;
    let source = &binding.registration.identity;
    if !activation.decoded.module.functions[0].pack_export {
        return Err(mismatch());
    }
    let module = &activation.decoded.module;
    let descriptor = crate::placement::activation_registration(module, toolchain, budget)?
        .ok_or_else(mismatch)?;
    if descriptor.name != registration.name
        || activation.decoded.identity(descriptor.source, budget)? != *source
        || address(at, descriptor.source)? != binding.registration.address
    {
        return Err(mismatch());
    }
    Ok(Some((at, factory_adapter)))
}
