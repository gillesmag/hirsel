//! Version 1 of the inventory authenticated by the release archive digest.

use super::{InventoryIndex, Registration};
use crate::{Failure, MemberKind, Result};
use hirsel_config_schema::install_layout;
use hirsel_config_schema::{
    Config, Limits,
    product_v1::{HostInventoryV1, HostOs, HostPayload, PayloadEntry},
};
use serde::Deserialize;
use std::{collections::BTreeMap, path::Path, sync::OnceLock};

pub(super) const HOST_INVENTORY: &str = "hirsel-host.json";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HostInventory {
    version: u8,
    target: String,
    linux_floor: Option<LinuxFloor>,
    roles: BTreeMap<String, Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LinuxFloor {
    glibc: String,
    interpreter: String,
    shared_libraries: Vec<String>,
}

fn contract_v1() -> &'static HostInventoryV1 {
    static CONTRACT: OnceLock<HostInventoryV1> = OnceLock::new();
    CONTRACT.get_or_init(|| {
        HostInventoryV1::read(include_bytes!("host-inventory-v1.hcfg"), Limits::default())
            .expect("built-in host inventory v1")
    })
}

fn required_roles(payload: &HostPayload) -> [(&str, &[PayloadEntry]); 7] {
    let HostPayload {
        assembly,
        certificates,
        fleet,
        ingress,
        platform,
        serving_pack,
        storage,
    } = payload;
    [
        ("assembly", assembly),
        ("certificates", certificates),
        ("fleet", fleet),
        ("ingress", ingress),
        ("platform", platform),
        ("serving-pack", std::slice::from_ref(serving_pack)),
        ("storage", storage),
    ]
}

fn llvm_library(os: &HostOs, path: &str) -> bool {
    let version = match os {
        HostOs::Linux(_) => path.strip_prefix("lib/libLLVM.so."),
        HostOs::Darwin => path
            .strip_prefix("lib/libLLVM.")
            .and_then(|s| s.strip_suffix(".dylib")),
    };
    version.is_some_and(|s| {
        s.split('.')
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    })
}

impl HostInventory {
    pub(super) fn check(
        &self,
        index: &InventoryIndex<'_>,
        registration: &Registration,
    ) -> Result<()> {
        if self.version != 1 || self.target != crate::host::HOST {
            return Err(Failure::integrity("unsupported host inventory"));
        }
        let contract = contract_v1();
        let target = &self.target;
        let (_, os) = contract
            .hosts
            .iter()
            .find(|(host, _)| host == target)
            .ok_or_else(|| Failure::integrity("unsupported inventory host"))?;
        match (os, &self.linux_floor) {
            (HostOs::Darwin, None) => {}
            (HostOs::Linux(required), Some(floor))
                if required.glibc == floor.glibc
                    && required.interpreter == floor.interpreter
                    && required.shared_libraries == floor.shared_libraries => {}
            _ => return Err(Failure::integrity("unsupported host library floor")),
        }

        let roles = required_roles(&contract.payload);
        if !self
            .roles
            .keys()
            .map(String::as_str)
            .eq(roles.iter().map(|(name, _)| *name))
        {
            return Err(Failure::integrity("unsupported host inventory roles"));
        }
        let PayloadEntry::Executable(pack) = &contract.payload.serving_pack else {
            unreachable!("v1 serving pack is executable")
        };
        if !matches!(&self.roles["serving-pack"][..], [path] if path == pack)
            || self
                .roles
                .iter()
                .any(|(role, paths)| role != "serving-pack" && paths.contains(pack))
        {
            return Err(Failure::integrity(
                "serving pack host overlaps another role",
            ));
        }

        let certificates = &self.roles["certificates"];
        let packages = &contract.certificate_packages;
        if packages
            .iter()
            .any(|name| index.contains_key(Path::new(name)) || certificates.contains(name))
            && !packages.iter().all(|name| certificates.contains(name))
        {
            return Err(Failure::integrity(
                "incomplete bundled certificate packages",
            ));
        }

        let helper = registration.exec_helpers.get(target).map(|p| p.as_path());
        for (role, required) in roles {
            let paths = &self.roles[role];
            if paths.windows(2).any(|pair| pair[0] >= pair[1]) {
                return Err(Failure::integrity(format!("invalid host role {role}")));
            }
            for entry in required {
                let (PayloadEntry::Data(path) | PayloadEntry::Executable(path)) = entry;
                if paths.binary_search(path).is_err() {
                    return Err(Failure::integrity(format!(
                        "incomplete {role} host inventory at {path}"
                    )));
                }
            }
            for path in paths {
                if path.split('/').any(|part| matches!(part, "" | "." | "..")) {
                    return Err(Failure::integrity(format!(
                        "invalid {role} host path {path}"
                    )));
                }
                let file = Path::new(path);
                let declared = required.iter().find_map(|e| match e {
                    PayloadEntry::Executable(name) if name == path => Some(true),
                    PayloadEntry::Data(name) if name == path => Some(false),
                    _ => None,
                });
                let executable = helper == Some(file)
                    || declared.unwrap_or_else(|| {
                        path.starts_with("bin/")
                            || install_layout::under(path, install_layout::LIBEXEC)
                            || path.ends_with("/hirsel-exec-helper")
                    });
                if !matches!(index.get(file), Some(MemberKind::File { executable: mode, .. }) if !executable || mode & 0o100 != 0)
                {
                    return Err(Failure::integrity(format!(
                        "incomplete {role} host payload at {path}"
                    )));
                }
            }
        }
        let executable_digest = |path: &str| match index.get(Path::new(path)) {
            Some(MemberKind::File {
                executable, sha256, ..
            }) if executable & 0o100 != 0 => Some(*sha256),
            _ => None,
        };
        let pack_digest = executable_digest(pack);
        let assembly = &self.roles["assembly"];
        let contains = |p: &Path| {
            p.to_str().is_some_and(|s| {
                assembly
                    .binary_search_by(|name| name.as_str().cmp(s))
                    .is_ok()
            })
        };
        let mut runtimes = registration
            .runtimes
            .iter()
            .filter(|row| row.target == *target)
            .peekable();
        let kit = format!("{}/{target}/", install_layout::LINK_KIT);
        if !assembly.iter().any(|path| llvm_library(os, path))
            || !assembly.iter().any(|path| path.starts_with(&kit))
            || !registration.links.get(target).is_some_and(|p| contains(p))
            || !helper.is_some_and(contains)
            || runtimes.peek().is_none()
            || !runtimes.all(|row| contains(&row.path))
            || executable_digest("hirsel") == executable_digest("bin/ld.lld")
            || assembly
                .iter()
                .filter_map(|path| executable_digest(path))
                .any(|digest| Some(digest) == pack_digest)
        {
            return Err(Failure::integrity(
                "invalid or overlapping host assembly payload",
            ));
        }
        Ok(())
    }
}
