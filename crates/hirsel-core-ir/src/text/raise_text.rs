//! A `raise` terminator's cause, as printed and parsed.
use super::*;

pub(super) fn print(cause: &RaiseCause) -> String {
    match cause {
        RaiseCause::Unwrap(None) => "unwrap".into(),
        RaiseCause::Unwrap(Some(a)) => format!("unwrap a{}", a.0),
        RaiseCause::Bounds => "bounds".into(),
        RaiseCause::Fail(a) => format!("fail a{}", a.0),
        RaiseCause::Assert {
            text,
            left,
            right,
            op,
        } => format!(
            "assert {} a{}, a{}, a{}",
            op.name(),
            text.0,
            left.0,
            right.0
        ),
        RaiseCause::Capacity {
            requested,
            available,
        } => format!("capacity v{}, v{}", requested.0, available.0),
    }
}

pub(super) fn parse(l: &mut Line<'_>) -> R<RaiseCause> {
    Ok(match l.next()? {
        "unwrap" if l.peek().is_some_and(|t| t.starts_with('a') && t != "at") => {
            RaiseCause::Unwrap(Some(AddressId(l.id('a')?)))
        }
        "unwrap" => RaiseCause::Unwrap(None),
        "bounds" => RaiseCause::Bounds,
        "fail" => RaiseCause::Fail(AddressId(l.id('a')?)),
        "assert" => {
            let op = l.next()?;
            let op =
                CompareOp::from_name(op).ok_or_else(|| format!("unknown comparison `{op}`"))?;
            let text = AddressId(l.id('a')?);
            l.expect(",")?;
            let left = AddressId(l.id('a')?);
            l.expect(",")?;
            RaiseCause::Assert {
                text,
                left,
                right: AddressId(l.id('a')?),
                op,
            }
        }
        "capacity" => {
            let requested = l.value()?;
            l.expect(",")?;
            RaiseCause::Capacity {
                requested,
                available: l.value()?,
            }
        }
        c => return Err(format!("unknown cause `{c}`")),
    })
}
