//! The package dev Catalog's keyed request shapes (S&R 30757): `DevRegister(seq, key, listen)`,
//! `DevLaunch(seq, key, assembly, List[ServiceArg], mode)` and `DevResult` carrying the member's
//! durable Place. Field and variant order follow `platform/launcher.hirsel`. The Rust session
//! wire in `hirsel-cli-launcher` implements [`Catalog`] once it carries these shapes.
use hirsel_core_driver::app::{self, Binding, EndpointValue, Protocol};

/// A service argument: literal text, or a typed endpoint the Catalog resolves before launch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServiceArg {
    ArgText(String),
    ArgEndpoint(EndpointArg),
}

/// `launcher.EndpointValue`: W1's [`EndpointValue`] without `delivery`, which is always
/// `Argument` for a service argument.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EndpointArg {
    pub consumer: String,
    pub slot: String,
    pub provider: String,
    pub export: String,
    pub address: String,
    pub protocol: Protocol,
    pub required: bool,
    pub source: Binding,
}

impl EndpointArg {
    /// Only `Argument` deliveries become service arguments.
    pub fn of(v: &EndpointValue) -> Option<Self> {
        (v.delivery == app::Kind::Argument).then(|| Self {
            consumer: v.consumer.clone(),
            slot: v.slot.clone(),
            provider: v.provider.clone(),
            export: v.export.clone(),
            address: v.address.clone(),
            protocol: v.protocol,
            required: v.required,
            source: v.source,
        })
    }
}

/// `DevResult(seq, Option[Child], String, Option[u64])`: the approved child, the refusal
/// text and the member's persisted Place number. A partial session reads the Place from here,
/// never from registration order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DevReply<C> {
    pub child: Option<C>,
    pub error: String,
    pub place: Option<u64>,
}

/// The keyed package dev Catalog of one `(workspace, App key)`. Each call is one request on
/// the private session; the sequence number belongs to the implementation.
pub trait Catalog {
    type Child: Clone;
    type Mode: Clone;
    fn register(&mut self, key: &str, listen: &str) -> std::io::Result<DevReply<Self::Child>>;
    fn launch(
        &mut self,
        key: &str,
        assembly: &[u8; 32],
        args: &[ServiceArg],
        mode: &Self::Mode,
    ) -> std::io::Result<DevReply<Self::Child>>;
}
