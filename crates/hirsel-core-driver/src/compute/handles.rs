//! Handle carriage in retained, instantiated type rows (including closure environments).
use hirsel_core_layout::{Body, FieldTy as F, Handle as H, Shape};

pub(super) fn check(shape: &Shape) -> Result<(), String> {
    let fields: &[hirsel_core_layout::Field] = match &shape.body {
        Body::Record(fields) => fields,
        Body::Variant(cases) => {
            for field in cases.iter().flat_map(|case| &case.fields) {
                check_field(&field.ty)?;
            }
            &[]
        }
    };
    for field in fields {
        check_field(&field.ty)?;
    }
    if let Some(held) = &shape.held {
        check_field(held)?;
    }
    Ok(())
}

fn check_field(ty: &F) -> Result<(), String> {
    match ty {
        F::Handle(handle) => match handle {
            H::Causes => Ok(()),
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
            check_field(k)?;
            check_field(v)
        }
        F::Seq(t)
        | F::Columns(t)
        | F::Array(t, _)
        | F::View(t)
        | F::FixedSpan(t)
        | F::SeqSpan(t)
        | F::IndexedSpan(t)
        | F::Locator(t) => check_field(t),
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
