//! Attach records on the launcher's ordered ingress stream.
pub(in crate::launcher) enum Route<'a> {
    Holder(Option<&'a str>),
    Reader(&'a str),
}

impl Route<'_> {
    pub(super) fn attach(self, transfer: u64, generation: u64, sockets_max: u64) -> Vec<u8> {
        let (role, key) = match self {
            Self::Holder(key) => (0, key.unwrap_or_default()),
            Self::Reader(key) => (1, key),
        };
        let mut order = vec![1];
        for word in [transfer, generation, sockets_max, role] {
            order.extend_from_slice(&word.to_le_bytes());
        }
        order.extend_from_slice(key.as_bytes());
        order
    }
}
