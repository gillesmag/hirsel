//! Private launch handshake for exporting committed replay outputs.

pub const CAPTURE_ENV: &str = "HIRSEL_CAPTURE_OUTPUTS_V1";

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Limits {
    pub bytes: u64,
    pub files: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            bytes: 64 << 20,
            files: 256,
        }
    }
}

impl Limits {
    pub fn request(self) -> String {
        if self == Self::default() {
            "1".into()
        } else {
            format!("limits-v1:{}:{}", self.bytes, self.files)
        }
    }

    pub fn from_request(request: &str) -> Option<Self> {
        if request == "1" {
            return Some(Self::default());
        }
        let (bytes, files) = request.strip_prefix("limits-v1:")?.split_once(':')?;
        Some(Self {
            bytes: bytes.parse().ok()?,
            files: files.parse().ok()?,
        })
    }
}
