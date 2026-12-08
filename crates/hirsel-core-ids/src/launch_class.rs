//! One approved Place class of a Hub serving launch (9424 §11.3).

/// One approved Place class of a Hub serving launch (9424 §11.3): the `Places` parameter
/// position a frame names, the class's 5-byte tag, its child bound, and the Catalog's drop
/// fence for the tag (empty when the class was never dropped).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchClass {
    pub param: u32,
    pub tag: [u8; 5],
    pub bound: u32,
    pub fence: Vec<u8>,
    pub key_bytes: u64,
    pub seed_bytes: u64,
    pub front_origin: String,
}

impl LaunchClass {
    /// Appends the class's ServingFields entry in Runner value-codec field order.
    pub(super) fn encode_into(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.param.to_le_bytes());
        field(out, &self.tag);
        out.extend_from_slice(&self.bound.to_le_bytes());
        field(out, &self.fence);
        out.extend_from_slice(&self.key_bytes.to_le_bytes());
        out.extend_from_slice(&self.seed_bytes.to_le_bytes());
        field(out, self.front_origin.as_bytes());
    }
}

pub(super) fn field(out: &mut Vec<u8>, data: &[u8]) {
    out.extend_from_slice(
        &u32::try_from(data.len())
            .expect("launch class field fits the value codec")
            .to_le_bytes(),
    );
    out.extend_from_slice(data);
}
