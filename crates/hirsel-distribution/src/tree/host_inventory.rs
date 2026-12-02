//! Contract of the host inventory authenticated by the release archive digest.

use super::{InventoryIndex, Registration};
use crate::{Failure, MemberKind, Result};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HostInventory {
    version: u8,
    target: String,
    linux_floor: Option<LinuxFloor>,
    roles: BTreeMap<String, Vec<PathBuf>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LinuxFloor {
    glibc: String,
    interpreter: String,
    shared_libraries: Vec<String>,
}

pub(super) const HOST_INVENTORY: &str = "hirsel-host.json";
const PACK_HOST: &str = "libexec/hirsel/pack_host";

impl HostInventory {
    pub(super) fn check(
        &self,
        index: &InventoryIndex<'_>,
        registration: &Registration,
    ) -> Result<()> {
        const ROLES: [&str; 7] = [
            "assembly",
            "certificates",
            "fleet",
            "ingress",
            "platform",
            "serving-pack",
            "storage",
        ];
        let target = crate::host::HOST;
        if self.version != 1
            || self.target != target
            || !self.roles.keys().map(String::as_str).eq(ROLES)
        {
            return Err(Failure::integrity("unsupported host inventory"));
        }
        let loader = crate::host::LINUX_LOADER;
        match (loader, &self.linux_floor) {
            (None, None) => {}
            (Some(loader), Some(floor))
                if floor.interpreter == loader
                    && floor.glibc == "2.28"
                    && floor.shared_libraries.iter().map(String::as_str).eq([
                        "libc.so.6",
                        "libdl.so.2",
                        "libgcc_s.so.1",
                        "libm.so.6",
                        "libpthread.so.0",
                        "librt.so.1",
                        "libstdc++.so.6",
                        "libz.so.1",
                    ]) => {}
            _ => return Err(Failure::integrity("unsupported host library floor")),
        }
        let pack = Path::new(PACK_HOST);
        if !matches!(&self.roles["serving-pack"][..], [path] if path == pack)
            || self.roles.iter().any(|(role, paths)| {
                role != "serving-pack" && paths.iter().any(|path| path == pack)
            })
        {
            return Err(Failure::integrity(
                "serving pack host overlaps another role",
            ));
        }
        for (role, required) in [
            ("platform", &["hirsel", "core-packages/platform-1.hpkg"][..]),
            ("ingress", &["hirsel", "core-packages/runner-1.hpkg"][..]),
            (
                "certificates",
                &[
                    "libexec/hirsel/certs_host",
                    "core-packages/certs-1.hpkg",
                    "core-packages/acme-1.hpkg",
                ][..],
            ),
            (
                "fleet",
                &["libexec/hirsel/fleet_control", "libexec/hirsel/fleet_link"][..],
            ),
            (
                "storage",
                &["core-packages/store-1.hpkg", "core-packages/runner-1.hpkg"][..],
            ),
        ] {
            if required
                .iter()
                .any(|name| !self.roles[role].iter().any(|path| path == Path::new(name)))
            {
                return Err(Failure::integrity(format!(
                    "incomplete {role} host inventory"
                )));
            }
        }
        let mut executables = BTreeMap::new();
        for (role, paths) in &self.roles {
            if paths.is_empty() || paths.windows(2).any(|pair| pair[0] >= pair[1]) {
                return Err(Failure::integrity(format!("invalid host role {role}")));
            }
            for path in paths {
                let display = path.to_string_lossy();
                let executable = display == "hirsel"
                    || display.starts_with("bin/")
                    || display.starts_with("libexec/hirsel/")
                    || display.ends_with("/hirsel-exec-helper");
                match index.get(path.as_path()) {
                    Some(MemberKind::File {
                        executable: mode,
                        sha256,
                        ..
                    }) if !executable || mode & 0o100 != 0 => {
                        if executable {
                            executables.insert(path.as_path(), *sha256);
                        }
                    }
                    _ => {
                        return Err(Failure::integrity(format!(
                            "incomplete {role} host payload at {display}"
                        )));
                    }
                }
            }
        }
        let assembly: BTreeSet<&Path> = self.roles["assembly"]
            .iter()
            .map(PathBuf::as_path)
            .collect();
        let required = [
            "hirsel",
            "bin/ld.lld",
            "bin/llvm-ar",
            "hirsel-core-toolchain.json",
        ];
        let runtimes: Vec<_> = registration
            .runtimes
            .iter()
            .filter(|row| row.target == target)
            .collect();
        let kit = format!("link/kit/{target}");
        let llvm = if loader.is_some() {
            "lib/libLLVM.so.23.1"
        } else {
            "lib/libLLVM.23.1.dylib"
        };
        if !required
            .iter()
            .all(|path| assembly.contains(Path::new(path)))
            || !assembly.contains(Path::new(llvm))
            || !assembly.iter().any(|path| path.starts_with(&kit))
            || !registration
                .links
                .get(target)
                .is_some_and(|path| assembly.contains(path.as_path()))
            || !registration
                .exec_helpers
                .get(target)
                .is_some_and(|path| assembly.contains(path.as_path()))
            || runtimes.is_empty()
            || !runtimes
                .into_iter()
                .all(|row| assembly.contains(row.path.as_path()))
            || assembly
                .iter()
                .filter_map(|path| executables.get(path))
                .any(|digest| *digest == executables[pack])
        {
            return Err(Failure::integrity(
                "invalid or overlapping host assembly payload",
            ));
        }
        Ok(())
    }
}
