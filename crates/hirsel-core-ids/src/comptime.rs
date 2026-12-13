use crate::ContentHash;

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ComptimeEnvelope {
    pub steps: u64,
    pub bytes: u64,
    pub activations: u32,
    pub package_steps: u64,
}

impl Default for ComptimeEnvelope {
    fn default() -> Self {
        Self {
            steps: 1 << 24,
            bytes: 1 << 26,
            activations: 4096,
            package_steps: 1 << 25,
        }
    }
}

impl ComptimeEnvelope {
    pub fn policy(self) -> ContentHash {
        ContentHash::of_parts(
            "hirsel.comptime-envelope.v1",
            [
                b"mem30-mem24-mem34.v1".as_slice(),
                &self.steps.to_le_bytes(),
                &self.bytes.to_le_bytes(),
                &self.activations.to_le_bytes(),
                &self.package_steps.to_le_bytes(),
            ],
        )
    }
}
