use super::launch_class::field;

pub fn valid_hub_entry(entry: &str) -> bool {
    let bytes = entry.as_bytes();
    (1..=64).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HubBindings {
    pub hub: String,
    pub activation: u64,
    pub catalog_instance: [u8; 16],
    pub rows: Vec<HubBinding>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HubBinding {
    pub source: HubClassScope,
    pub source_template: Option<[u8; 32]>,
    pub parameter: String,
    pub position: u64,
    pub endpoint: HubEndpoint,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HubClassScope {
    pub class_name: String,
    pub tag: [u8; 5],
    pub fence: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HubEndpoint {
    HubEntry(HubEntryBinding),
    DelegatedPlaces(HubClassScope),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HubEntryBinding {
    pub name: String,
    pub key: Vec<u8>,
    pub args: Vec<u8>,
    pub result: Vec<u8>,
    pub bytes_max: u64,
    pub steps: u64,
    pub reply_max: u64,
}

impl HubClassScope {
    fn encode_into(&self, out: &mut Vec<u8>) {
        field(out, self.class_name.as_bytes());
        out.extend_from_slice(&self.tag);
        field(out, &self.fence);
    }
}

impl HubBindings {
    pub fn bind_genesis(bytes: &mut [u8], hub: &str, version: u64) -> bool {
        let Some((present, rest)) = bytes.split_at_mut_checked(4) else {
            return false;
        };
        if present != 1u32.to_le_bytes() {
            return false;
        }
        let Some((length, rest)) = rest.split_at_mut_checked(4) else {
            return false;
        };
        if u32::from_le_bytes(length.try_into().expect("four bytes")) as usize != hub.len() {
            return false;
        }
        let Some((name, rest)) = rest.split_at_mut_checked(hub.len()) else {
            return false;
        };
        let Some(slot) = rest.get_mut(..8) else {
            return false;
        };
        if name != hub.as_bytes() || slot != [0; 8] || version == 0 {
            return false;
        }
        slot.copy_from_slice(&version.to_le_bytes());
        true
    }

    pub(super) fn encode_into(&self, out: &mut Vec<u8>) {
        field(out, self.hub.as_bytes());
        out.extend_from_slice(&self.activation.to_le_bytes());
        out.extend_from_slice(&self.catalog_instance);
        let count = u32::try_from(self.rows.len()).expect("launch bindings fit the value codec");
        out.extend_from_slice(&count.to_le_bytes());
        for row in &self.rows {
            row.source.encode_into(out);
            out.extend_from_slice(&u32::from(row.source_template.is_some()).to_le_bytes());
            if let Some(selected) = row.source_template {
                out.extend_from_slice(&selected);
            }
            field(out, row.parameter.as_bytes());
            out.extend_from_slice(&row.position.to_le_bytes());
            match &row.endpoint {
                HubEndpoint::HubEntry(entry) => {
                    out.extend_from_slice(&0u32.to_le_bytes());
                    field(out, entry.name.as_bytes());
                    field(out, &entry.key);
                    field(out, &entry.args);
                    field(out, &entry.result);
                    out.extend_from_slice(&entry.bytes_max.to_le_bytes());
                    out.extend_from_slice(&entry.steps.to_le_bytes());
                    out.extend_from_slice(&entry.reply_max.to_le_bytes());
                }
                HubEndpoint::DelegatedPlaces(target) => {
                    out.extend_from_slice(&1u32.to_le_bytes());
                    target.encode_into(out);
                }
            }
        }
    }
}

impl super::Metadata {
    pub fn with_hub_bindings(mut self, bindings: HubBindings) -> Self {
        self.hub_bindings.clear();
        self.hub_bindings.extend_from_slice(&1u32.to_le_bytes());
        bindings.encode_into(&mut self.hub_bindings);
        self.hub_bindings.extend_from_slice(&[0; 8]);
        self
    }

    pub fn with_hub_binding_bytes(mut self, bytes: Vec<u8>) -> Self {
        self.hub_bindings = bytes;
        self
    }
}
