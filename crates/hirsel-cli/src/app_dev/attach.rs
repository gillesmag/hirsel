//! `hirsel dev --attach CONSUMER/SLOT=ADDRESS`: a declared input bound to a service the caller
//! already runs. The checker validates the attachment against the declared input and its
//! protocol and never starts or stops its provider; the address is the caller's and is
//! delivered to the consumer exactly as an attached input's address.
use hirsel_core_driver::app::{Attachment, Binding, CheckedPlan, Protocol};
use std::collections::BTreeMap;

/// One `--attach` value: the attachment the checker validates, and the text the consumer
/// receives for it. An HTTP input keeps its `http://` origin; a stream or datagram input
/// receives `HOST:PORT`, as a session-bound one does.
pub fn attachment(text: &str) -> Result<(Attachment, String), String> {
    let syntax = || format!("--attach {text:?}: expected CONSUMER/SLOT=SCHEME://HOST:PORT");
    let (input, address) = text.split_once('=').ok_or_else(syntax)?;
    let (key, slot) = input.split_once('/').ok_or_else(syntax)?;
    let (scheme, at) = address.split_once("://").ok_or_else(syntax)?;
    if key.is_empty() || slot.is_empty() || at.is_empty() || at.contains('/') {
        return Err(syntax());
    }
    let (protocol, delivered) = match scheme {
        "http" => (Protocol::Http, address.to_owned()),
        "tcp" => (Protocol::Stream, at.to_owned()),
        "udp" => (Protocol::Datagram, at.to_owned()),
        _ => return Err(format!("--attach {text:?}: the scheme is http, tcp or udp")),
    };
    Ok((
        Attachment {
            key: key.into(),
            slot: slot.into(),
            protocol,
        },
        delivered,
    ))
}

/// Deliver each attached input's caller address on the checked plan's external bindings.
/// The checker already refused an attachment that names no declared input.
pub fn deliver(plan: &mut CheckedPlan, addresses: &BTreeMap<(String, String), String>) {
    for b in &mut plan.connect.bindings {
        if b.source == Binding::External
            && let Some(address) = addresses.get(&(b.consumer.clone(), b.slot.clone()))
        {
            b.address = address.clone();
        }
    }
}
