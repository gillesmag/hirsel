//! Map the admitted entry's per-kind indices to sealed sources. Only this launcher
//! opens the vault. Each start gets a new pipe and the current generation.
use crate::sealed_store::Vault;
use hirsel_core_ids::launch::GrantKind;
use hirsel_core_ir::release_recipe::GrantBinding;
use hirsel_core_net::{
    SecretSource,
    secret_rights::{self, ENTRY_CRED, ENTRY_SECRET, SecretRight},
};
use std::{io, path::Path};

pub(crate) struct Entry {
    label: u64,
    name: String,
    policy: String,
}

impl Entry {
    pub(crate) fn secret(index: u32, name: &str, policy: String) -> Self {
        Self {
            label: secret_rights::label(ENTRY_SECRET, index),
            name: name.into(),
            policy,
        }
    }
    pub(crate) fn recipe(grants: &[GrantBinding]) -> Vec<Self> {
        let mut entries = Vec::new();
        for (kind, set) in [
            (GrantKind::Secret, ENTRY_SECRET),
            (GrantKind::Cred, ENTRY_CRED),
        ] {
            for (index, grant) in grants.iter().filter(|g| g.kind == kind).enumerate() {
                if let [source, policy] = grant.values.as_slice()
                    && let Some(SecretSource::Sealed(name)) = SecretSource::parse(source)
                {
                    entries.push(Self {
                        label: secret_rights::label(set, index as u32),
                        name: name.into(),
                        policy: policy.clone(),
                    });
                }
            }
        }
        entries
    }
    pub(crate) fn check_recipe(grants: &[GrantBinding]) -> io::Result<Vec<Self>> {
        let entries = Self::recipe(grants);
        for entry in &entries {
            if crate::sealed_store::is_host_reserved(&entry.name) {
                return Err(crate::sealed_store::refused_detail(format!(
                    "sealed secret `{}` is host-reserved",
                    entry.name
                )));
            }
        }
        Ok(entries)
    }
    fn read(&self, vault: &Vault) -> io::Result<SecretRight> {
        if crate::sealed_store::is_host_reserved(&self.name) {
            return Err(crate::sealed_store::refused_detail(format!(
                "sealed secret `{}` is host-reserved",
                self.name
            )));
        }
        Ok(SecretRight {
            label: self.label,
            policy: self.policy.clone(),
            material: vault.resolve(&self.name)?,
        })
    }
}

pub(crate) fn rights(entries: &[Entry], state: &Path) -> io::Result<Vec<SecretRight>> {
    let vault = Vault::at(state);
    entries.iter().map(|entry| entry.read(&vault)).collect()
}
