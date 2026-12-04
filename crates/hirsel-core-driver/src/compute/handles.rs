//! Handle carriage in retained, instantiated type rows (including closure environments).
use hirsel_core_front::{DeclBody, Program, Role, TyId, TyKind, TyRead};
use hirsel_core_layout::{Body, FieldTy as F, Handle as H, Shape};
use std::collections::BTreeSet;

fn packet_resource(name: &str) -> bool {
    matches!(
        name,
        "core@1/schedule/Schedule" | "core@1/packet/Sealer" | "core@1/packet/Opener"
    )
}

// Layout erases the type of media handles in container fields. Check their
// names in the source signature before relying on the retained opcode list.
pub(super) fn check_packet_types(program: &Program<'_>, ty: TyId) -> Result<(), String> {
    let mut pending = vec![ty];
    let mut seen = BTreeSet::new();
    while let Some(ty) = pending.pop() {
        if !seen.insert(ty) {
            continue;
        }
        match program.types.kind(ty) {
            TyKind::Adt(id, args) => {
                let decl = &program.decls[id.index()];
                if decl.role == Some(Role::Media) && !packet_resource(&decl.path.to_string()) {
                    return Err(format!("unavailable packet resource {}", decl.path));
                }
                pending.extend(args);
                match decl.body {
                    DeclBody::Alias(ty) => pending.push(ty),
                    _ => pending.extend(decl.all_fields().map(|field| field.ty)),
                }
            }
            TyKind::Tuple(items) => pending.extend(items),
            TyKind::Array(t, _) | TyKind::View(t) => pending.push(*t),
            TyKind::Anchored(t, root) => pending.extend([*t, *root]),
            TyKind::Fn(params, result, ..) => {
                pending.extend(params.iter().map(|(_, ty)| *ty));
                pending.push(*result);
            }
            _ => {}
        }
    }
    Ok(())
}

pub(super) fn check(shape: &Shape, packet_fixture: bool) -> Result<(), String> {
    if packet_fixture
        && matches!(shape.held, Some(F::Handle(H::Media)))
        && !packet_resource(&shape.name)
    {
        return Err("unavailable packet resource".into());
    }
    let fields: &[hirsel_core_layout::Field] = match &shape.body {
        Body::Record(fields) => fields,
        Body::Variant(cases) => {
            for field in cases.iter().flat_map(|case| &case.fields) {
                check_field(&field.ty, packet_fixture)?;
            }
            &[]
        }
    };
    for field in fields {
        check_field(&field.ty, packet_fixture)?;
    }
    if let Some(held) = &shape.held {
        check_field(held, packet_fixture)?;
    }
    Ok(())
}

fn check_field(ty: &F, packet_fixture: bool) -> Result<(), String> {
    match ty {
        F::Handle(handle) => match handle {
            H::Causes => Ok(()),
            H::Secret | H::Media if packet_fixture => Ok(()),
            H::Task
            | H::Sender
            | H::Receiver
            | H::Latest
            | H::Client
            | H::Inbox
            | H::Capability
            | H::HostFile
            | H::Socket
            | H::Flow
            | H::Secret
            | H::Media
            | H::Code
            | H::CodeSlot
            | H::Held => Err(format!("unavailable handle {handle:?}")),
        },
        F::Map(k, v) => {
            check_field(k, packet_fixture)?;
            check_field(v, packet_fixture)
        }
        F::Seq(t)
        | F::Columns(t)
        | F::Array(t, _)
        | F::View(t)
        | F::FixedSpan(t)
        | F::SeqSpan(t)
        | F::IndexedSpan(t)
        | F::Locator(t) => check_field(t, packet_fixture),
        F::Shared(_) => Err("shared task-owned value".into()),
        // References point into the same retained table. Each row is checked once.
        F::Scalar(_)
        | F::Vector(_)
        | F::Inline(_)
        | F::Box(_)
        | F::Rc(_)
        | F::Arc(_)
        | F::RegionRef(_)
        | F::Fn
        | F::OwnFn
        | F::Borrow
        | F::Text
        | F::Link(_)
        | F::FrozenBytes => Ok(()),
    }
}
