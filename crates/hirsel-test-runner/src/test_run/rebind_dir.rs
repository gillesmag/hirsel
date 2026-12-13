//! Local directory overrides. The resolved paths stay with the caller; only
//! rights-tagged descriptor slots reach the linker or a release recipe.
use super::slots::InheritedSlots;
use hirsel_core_driver::{CheckProduct, native::EntryDecl};
use hirsel_core_ids::{
    DefPath,
    launch::{INHERITED_SLOT, READ_ONLY_DIR_PREFIX, installed_dir_path, read_only_dir_path},
};
use hirsel_pkg::package_dir::TestRuns;
use serde::Serialize;
use std::{collections::BTreeMap, io, path::Path, process::Command};

/// Caller-supplied parameter names and roots, before binding to a checked entry.
#[derive(Default)]
pub struct DirRequests(BTreeMap<String, String>);

fn dir_parameters(decl: &EntryDecl) -> impl Iterator<Item = &str> {
    decl.parameters
        .iter()
        .filter(|p| p.ty == "core@1/core/Dir")
        .map(|p| p.name.as_str())
}

impl DirRequests {
    pub fn add(&mut self, value: &str) -> Result<(), String> {
        use hirsel_core_syntax::{Symbols, TokenKind, lex};
        let (name, root) = value
            .split_once('=')
            .ok_or("--rebind-dir requires PARAM=ABS_PATH")?;
        let parsed = lex(name, &mut Symbols::default());
        if name == "_"
            || !parsed.diagnostics.is_empty()
            || !matches!(parsed.tokens.as_slice(), [name_token, eof] if name_token.kind == TokenKind::Ident && eof.kind == TokenKind::Eof && name_token.span.start == 0 && name.len() == name_token.span.end as usize)
        {
            return Err(format!("--rebind-dir: invalid parameter {name:?}"));
        }
        if self.contains(name) {
            return Err(format!("--rebind-dir: duplicate parameter {name:?}"));
        }
        let path = Path::new(root);
        if !path.is_absolute() {
            return Err(format!(
                "--rebind-dir {name}: expected an absolute directory path"
            ));
        }
        let metadata = path
            .metadata()
            .map_err(|error| format!("--rebind-dir {name}: directory {root:?}: {error}"))?;
        if !metadata.is_dir() {
            return Err(format!("--rebind-dir {name}: {root:?} is not a directory"));
        }
        self.0.insert(name.to_owned(), root.to_owned());
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn contains(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }

    pub fn resolve(
        &self,
        definition: &DefPath,
        decl: &EntryDecl,
        directories: &mut [String],
    ) -> Result<DirRebindings, String> {
        for name in self.0.keys() {
            let Some(parameter) = decl.parameters.iter().find(|p| &p.name == name) else {
                return Err(format!(
                    "--rebind-dir: unknown parameter {name:?} of {definition}"
                ));
            };
            if parameter.ty != "core@1/core/Dir" {
                return Err(format!(
                    "--rebind-dir: parameter {name:?} of {definition} is not a Dir"
                ));
            }
        }
        let mut resolved = Vec::new();
        for (slot, parameter) in dir_parameters(decl).enumerate() {
            let Some(new_root) = self.0.get(parameter) else {
                continue;
            };
            let directory = directories.get_mut(slot).ok_or_else(|| format!("--rebind-dir: {definition} parameter {parameter:?} has no bound physical manifest directory"))?;
            let read_only = read_only_dir_path(directory);
            let old_root = read_only.unwrap_or(directory);
            if old_root.starts_with('\0') && installed_dir_path(directory).is_none() {
                return Err(format!(
                    "--rebind-dir: {definition} parameter {parameter:?} has a scoped or simulated directory slot"
                ));
            }
            let rights = if read_only.is_some() {
                Rights::ReadOnly
            } else {
                Rights::ReadWrite
            };
            resolved.push(Rebinding {
                definition: definition.to_string(),
                parameter: parameter.to_owned(),
                old_root: installed_dir_path(directory).map_or_else(
                    || old_root.to_owned(),
                    |path| format!("InstalledDir={path}"),
                ),
                new_root: new_root.clone(),
                rights,
                slot,
            });
            *directory = match rights {
                Rights::ReadOnly => format!("{READ_ONLY_DIR_PREFIX}{INHERITED_SLOT}"),
                Rights::ReadWrite => INHERITED_SLOT.to_owned(),
            };
        }
        Ok(DirRebindings(resolved))
    }

    pub fn resolve_test(
        &self,
        product: &CheckProduct,
        test: &DefPath,
        runs: &TestRuns,
    ) -> Result<ReboundTestDirs, String> {
        if !runs.from_manifest() {
            return Err("--rebind-dir requires manifest test grants".into());
        }
        let decl = product
            .entry_decl(test)
            .map_err(|error| error.to_string())?;
        let mut directories = runs.for_test(test).1.directories.clone();
        super::selection::bind_fixtures(
            &decl.parameters,
            &runs.fixtures,
            &mut directories,
            Some(self),
        )
        .map_err(|error| error.to_string())?;
        let rebindings = self.resolve(test, decl, &mut directories)?;
        Ok(ReboundTestDirs {
            directories,
            rebindings,
        })
    }
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Rights {
    ReadOnly,
    ReadWrite,
}

#[derive(Serialize)]
struct Rebinding {
    definition: String,
    parameter: String,
    old_root: String,
    new_root: String,
    rights: Rights,
    #[serde(skip)]
    slot: usize,
}

/// The local receipt and the directory descriptors needed to deliver it.
#[derive(Serialize)]
#[serde(transparent)]
pub struct DirRebindings(Vec<Rebinding>);

impl DirRebindings {
    pub fn show(&self) {
        for binding in &self.0 {
            let rights = match binding.rights {
                Rights::ReadOnly => "read_only",
                Rights::ReadWrite => "read_write",
            };
            eprintln!(
                "rebind-dir: {} {}: {:?} -> {:?} ({rights}, live)",
                binding.definition, binding.parameter, binding.old_root, binding.new_root
            );
        }
    }

    pub(super) fn inherit(&self, slots: &mut InheritedSlots) {
        for binding in &self.0 {
            slots.push(Path::new(&binding.new_root), binding.slot);
        }
    }

    pub fn pass(&self, child: &mut Command) -> io::Result<()> {
        let mut slots = InheritedSlots::default();
        self.inherit(&mut slots);
        slots.pass(child)
    }
}

/// The whole selected test's effective directory list, including other fixtures.
pub struct ReboundTestDirs {
    pub(super) directories: Vec<String>,
    pub rebindings: DirRebindings,
}
