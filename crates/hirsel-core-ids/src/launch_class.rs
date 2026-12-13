#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchClass {
    pub param: u32,
    pub tag: [u8; 5],
    pub bound: u32,
    pub fence: Vec<u8>,
    pub key_bytes: u64,
    pub seed_bytes: u64,
    pub front_origin: String,
    pub name: String,
    pub incarnation: u64,
    pub room: LaunchRoom,
    pub tenant: String,
    pub hub: (String, u64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaunchRoom {
    Pool(String),
    Process,
    ScopedPool(u32),
}

impl super::Metadata {
    pub fn with_classes(mut self, classes: Vec<LaunchClass>) -> Self {
        self.classes = classes;
        self
    }

    pub fn classes(&self) -> &[LaunchClass] {
        &self.classes
    }

    pub fn with_caller_birth(mut self, birth: Option<String>) -> Self {
        self.caller_birth = birth;
        self
    }

    pub fn caller_birth(&self) -> Option<&str> {
        self.caller_birth.as_deref()
    }
}

impl LaunchRoom {
    pub fn argument(&self) -> String {
        match self {
            Self::Pool(name) => format!("pool.{}", hex(name.as_bytes())),
            Self::Process => "process".into(),
            Self::ScopedPool(max_pools) => format!("scoped.{max_pools}"),
        }
    }

    pub fn parse_argument(text: &str) -> Option<Self> {
        if text == "process" {
            return Some(Self::Process);
        }
        if let Some(digits) = text.strip_prefix("scoped.") {
            let n: u32 = digits.parse().ok()?;
            return (n != 0 && n.to_string() == digits).then_some(Self::ScopedPool(n));
        }
        let name = text.strip_prefix("pool.")?;
        if name.len() % 2 != 0
            || name
                .bytes()
                .any(|b| !matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return None;
        }
        let bytes = (0..name.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&name[i..i + 2], 16).ok())
            .collect::<Option<Vec<u8>>>()?;
        String::from_utf8(bytes).ok().map(Self::Pool)
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

impl LaunchClass {
    pub(super) fn encode_into(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.param.to_le_bytes());
        field(out, &self.tag);
        out.extend_from_slice(&self.bound.to_le_bytes());
        field(out, &self.fence);
        out.extend_from_slice(&self.key_bytes.to_le_bytes());
        out.extend_from_slice(&self.seed_bytes.to_le_bytes());
        field(out, self.front_origin.as_bytes());
        field(out, self.name.as_bytes());
        out.extend_from_slice(&self.incarnation.to_le_bytes());
        match &self.room {
            LaunchRoom::Pool(name) => {
                out.extend_from_slice(&0u32.to_le_bytes());
                field(out, name.as_bytes());
            }
            LaunchRoom::Process => out.extend_from_slice(&1u32.to_le_bytes()),
            LaunchRoom::ScopedPool(max_pools) => {
                out.extend_from_slice(&2u32.to_le_bytes());
                out.extend_from_slice(&max_pools.to_le_bytes());
            }
        }
        field(out, self.tenant.as_bytes());
        field(out, self.hub.0.as_bytes());
        out.extend_from_slice(&self.hub.1.to_le_bytes());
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
