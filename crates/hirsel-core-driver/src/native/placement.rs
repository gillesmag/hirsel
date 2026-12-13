use hirsel_core_ir::release_recipe::Placement;
use hirsel_mod::{Class, Mask, Module, ROWS, private_runner_row};
use serde::Serialize;
use std::fmt;

#[derive(Debug, Serialize)]
pub struct ModulePlacement {
    pub roots: Vec<Root>,
    pub pools: [Pool; 3],
}

#[derive(Debug, Serialize)]
pub struct Root {
    pub name: String,
    pub identity: String,
    pub role: &'static str,
}

#[derive(Debug, Serialize)]
pub struct Pool {
    pub pool: &'static str,
    #[serde(flatten)]
    pub verdict: Verdict,
}

#[derive(Debug, Serialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum Verdict {
    Admits,
    Blocked { imports: Vec<BlockingImport> },
}

#[derive(Debug, Serialize)]
pub struct BlockingImport {
    pub row: u32,
    pub symbol: &'static str,
    pub class: &'static str,
    pub runner_only: bool,
}

/// Human-readable class name for a PACK-7 import class.
pub fn class_name(class: Class) -> &'static str {
    match class {
        Class::Pure => "pure",
        Class::Metered => "metered",
        Class::Task => "task",
        Class::Provider => "provider",
        Class::Foreign => "foreign",
        Class::Exec => "exec",
        Class::Launch => "launch",
    }
}

/// Check that a module's complete import table fits the serving pool's PACK-7 mask
/// (`Mask::PROVIDER`, `serving = true`).
pub fn check_serving_pack7(module: &Module<'_>) -> Result<(), crate::NativeStop> {
    check_serving_pack7_iter(module.imports())
}

/// Check an unencoded module's import table against the serving pool's PACK-7 mask
/// before streaming it to disk.
pub fn check_serving_pack7_imports(imports: &[u32]) -> Result<(), crate::NativeStop> {
    check_serving_pack7_iter(imports.iter().copied())
}

fn check_serving_pack7_iter(
    imports: impl IntoIterator<Item = u32>,
) -> Result<(), crate::NativeStop> {
    for row in imports {
        if !Mask::PROVIDER.admits_row(row, true) {
            let (symbol, class) = ROWS[row as usize];
            return Err(crate::NativeStop::Pack7 {
                row,
                symbol,
                class: class_name(class),
            });
        }
    }
    Ok(())
}

impl ModulePlacement {
    pub(crate) fn program(module: &Module<'_>, definition: &str) -> Self {
        let entry = module.entries().next().expect("linked Program root");
        Self::new(
            vec![Root {
                name: definition.into(),
                identity: entry.identity.to_string(),
                role: "program",
            }],
            module,
        )
    }

    pub(crate) fn place(
        module: &Module<'_>,
        binding: &Placement,
        install: &hirsel_core_ids::DefPath,
    ) -> Self {
        let entries: Vec<_> = module.entries().collect();
        let imports: Vec<_> = module.imports().collect();
        Self::place_from_parts(&imports, &entries, binding, install)
    }

    pub(crate) fn place_from_parts(
        imports: &[u32],
        entries: &[hirsel_mod::Entry],
        binding: &Placement,
        install: &hirsel_core_ids::DefPath,
    ) -> Self {
        let mut roots: Vec<_> = [
            ("registration", &binding.registration.identity),
            ("serving_factory", &binding.factory.identity),
        ]
        .into_iter()
        .map(|(role, identity)| Root {
            name: identity.definition.to_string(),
            identity: identity.digest().to_string(),
            role,
        })
        .collect();
        for (role, label) in [
            (hirsel_mod::EntryRole::ClassInstall, "class_install"),
            (hirsel_mod::EntryRole::Prepare, "prepare"),
        ] {
            let entry = entries
                .iter()
                .find(|row| row.role == role)
                .expect("parsed Place");
            roots.push(Root {
                name: install.to_string(),
                identity: entry.identity.to_string(),
                role: label,
            });
        }
        Self::from_imports(roots, imports)
    }

    fn new(roots: Vec<Root>, module: &Module<'_>) -> Self {
        let imports: Vec<u32> = module.imports().collect();
        Self::from_imports(roots, &imports)
    }

    fn from_imports(roots: Vec<Root>, imports: &[u32]) -> Self {
        let pools = [
            ("pure", Mask::PURE, false),
            ("provider", Mask::PROVIDER, false),
            ("serving", Mask::PROVIDER, true),
        ]
        .map(|(pool, mask, serving)| {
            let imports: Vec<_> = imports
                .iter()
                .copied()
                .filter(|&row| !mask.admits_row(row, serving))
                .map(|row| {
                    let (symbol, class) = ROWS[row as usize];
                    BlockingImport {
                        row,
                        symbol,
                        class: class_name(class),
                        runner_only: private_runner_row(row),
                    }
                })
                .collect();
            let verdict = if imports.is_empty() {
                Verdict::Admits
            } else {
                Verdict::Blocked { imports }
            };
            Pool { pool, verdict }
        });
        Self { roots, pools }
    }
}

impl fmt::Display for ModulePlacement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "Module placement (PACK-7)")?;
        for root in &self.roots {
            writeln!(f, "  {} {}", root.role.replace('_', " "), root.name)?;
        }
        for pool in &self.pools {
            match &pool.verdict {
                Verdict::Admits => writeln!(f, "  {}: admits", pool.pool)?,
                Verdict::Blocked { imports } => {
                    write!(f, "  {}: blocked by ", pool.pool)?;
                    for (i, import) in imports.iter().enumerate() {
                        if i != 0 {
                            write!(f, ", ")?;
                        }
                        let authority = if import.runner_only {
                            ", launcher only"
                        } else {
                            ""
                        };
                        write!(f, "{} ({}{})", import.symbol, import.class, authority)?;
                    }
                    writeln!(f)?;
                }
            }
        }
        Ok(())
    }
}

impl crate::native::Backend {
    /// How a module this backend builds places its cells: a development backend leaves
    /// room for edits, a release backend packs.
    pub fn density(self) -> hirsel_mod::Density {
        match self {
            Self::Cranelift => hirsel_mod::Density::Edit,
            Self::Llvm => hirsel_mod::Density::Packed,
        }
    }
}
