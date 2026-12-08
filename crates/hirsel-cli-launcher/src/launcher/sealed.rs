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

#[derive(Clone)]
enum Source {
    Sealed(String),
    Environment(String),
}

#[derive(Clone)]
pub struct Entry {
    label: u64,
    source: Source,
    policy: String,
}

impl Entry {
    pub fn secret(index: u32, name: &str, policy: String) -> Self {
        Self {
            label: secret_rights::label(ENTRY_SECRET, index),
            source: Source::Sealed(name.into()),
            policy,
        }
    }
    pub fn recipe(grants: &[GrantBinding]) -> Vec<Self> {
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
                        source: Source::Sealed(name),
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
            if let Source::Sealed(name) = &entry.source
                && crate::sealed_store::is_host_reserved(name)
            {
                return Err(crate::sealed_store::refused_detail(format!(
                    "sealed secret `{name}` is host-reserved"
                )));
            }
        }
        Ok(entries)
    }
    pub(super) fn packed_recipe(grants: &[GrantBinding]) -> io::Result<Vec<Self>> {
        let mut entries = Self::check_recipe(grants)?;
        for (index, grant) in grants
            .iter()
            .filter(|g| g.kind == GrantKind::Secret)
            .enumerate()
        {
            if let [source, policy] = grant.values.as_slice()
                && let Some(SecretSource::Env(name)) = SecretSource::parse(source)
            {
                entries.push(Self {
                    label: secret_rights::label(ENTRY_SECRET, index as u32),
                    source: Source::Environment(name),
                    policy: policy.clone(),
                });
            }
        }
        Ok(entries)
    }
}

pub(crate) fn rights(entries: &[Entry], state: &Path) -> io::Result<Vec<SecretRight>> {
    read(entries, state, |_| None)
}

pub(super) fn packed_rights(
    entries: &[Entry],
    state: &Path,
    workdir: &Path,
    dev: bool,
) -> io::Result<Vec<SecretRight>> {
    read(entries, state, |name| {
        crate::child_env::packed_secret(name, workdir, dev)
    })
}

fn read(
    entries: &[Entry],
    state: &Path,
    env: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> io::Result<Vec<SecretRight>> {
    use std::os::unix::ffi::OsStringExt;
    let vault = Vault::at(state);
    entries
        .iter()
        .map(|entry| {
            let material = match &entry.source {
                Source::Sealed(name) => {
                    if crate::sealed_store::is_host_reserved(name) {
                        return Err(crate::sealed_store::refused_detail(format!(
                            "sealed secret `{name}` is host-reserved"
                        )));
                    }
                    vault.resolve(name)?
                }
                Source::Environment(name) => {
                    let value = env(name).filter(|v| !v.is_empty()).ok_or_else(|| {
                        io::Error::other(format!(
                            "[secret] source environment variable `{name}` is missing or empty"
                        ))
                    })?;
                    value.into_vec().into()
                }
            };
            Ok(SecretRight {
                label: entry.label,
                policy: entry.policy.clone(),
                material,
            })
        })
        .collect()
}
