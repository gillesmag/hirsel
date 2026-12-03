//! Select a library registration and compile a private native Describe entry.
use crate::{CheckRequest, Checked, DefPath, Driver, Meter, checked::CheckReuse};
use hirsel_core_front::{FnDecl, Program, TyId};
use hirsel_core_ids::PackageId;
use hirsel_core_resolve::{CapturedSource, ModuleSource};
use std::io;

pub(super) struct Selection {
    package: PackageId,
    entry: Option<Entry>,
}

struct Entry {
    path: DefPath,
    source: String,
}

impl Driver {
    /// Check the package, then use a Describe-only entry for a library Place.
    /// An existing executable entry uses the result of the ordinary check.
    pub fn check_for_sdk(
        &mut self,
        mut request: CheckRequest,
        package: &PackageId,
        meter: &mut Meter,
    ) -> io::Result<(Checked, Option<DefPath>)> {
        let mut selection = Selection {
            package: package.clone(),
            entry: None,
        };
        let prepared = self.prepared_image;
        let checked = self.check_reusing(
            request.clone(),
            meter,
            None,
            CheckReuse::Sdk(&mut selection),
        )?;
        let Some(entry) = selection.entry else {
            return Ok((checked, None));
        };
        drop(checked);
        let package = request
            .inputs
            .packages
            .iter_mut()
            .find(|p| &p.package == package)
            .expect("the selected registration belongs to the source package");
        // The generated executable has no serving exports.
        if let Some(namespace) = &mut package.namespace {
            namespace.program_exports.clear();
        }
        let mut file = format!("@sdk/{}.hirsel", entry.path.0.name);
        while package.sources.iter().any(|source| {
            source.file == std::path::Path::new(&file)
                || source
                    .captured
                    .as_ref()
                    .and_then(|c| c.package_path.as_deref())
                    == Some(file.as_str())
        }) {
            file.insert_str(file.len() - ".hirsel".len(), "_");
        }
        package.sources.push(ModuleSource {
            file: file.clone().into(),
            modules: entry.path.0.modules.clone(),
            signatures: false,
            foreign: None,
            captured: Some(CapturedSource {
                bytes: entry.source.into(),
                name: Some(file.clone()),
                on_disk: false,
                package_path: Some(file),
                test: false,
            }),
        });
        request.entry = Some(entry.path.clone());
        self.prepared_image = prepared;
        Ok((self.check_recorded(request, meter, None)?, Some(entry.path)))
    }
}

/// Discover the registration before PROG-3 checks the native entry's parameters.
pub(super) fn check_entry(
    sdk: Option<&mut Selection>,
    program: &Program<'_>,
    selected: Option<&DefPath>,
) -> io::Result<Option<DefPath>> {
    if let (Some(sdk), Some(selected)) = (sdk, selected) {
        sdk.select(program, selected)?;
        if sdk.entry.is_some() {
            return Ok(None);
        }
    }
    Ok(selected.cloned())
}

impl Selection {
    fn select(&mut self, p: &Program<'_>, entry: &DefPath) -> io::Result<()> {
        if !p.refusals.is_empty() || !p.gaps.is_empty() || !p.resource_refusals.is_empty() {
            return Ok(());
        }
        let own = || {
            p.fns
                .iter()
                .filter(|f| f.path.0.package == self.package && !f.is_test && f.body.is_some())
        };
        let (place, handles) = if let Some(f) = p.function(entry) {
            let Some(handles) = p.place_registration_handles(f) else {
                return Ok(());
            };
            if f.path.0.package != self.package || !f.visibility.is_public() || f.body.is_none() {
                return Err(io::Error::other(format!(
                    "Place registration {entry} must be a public function of the selected package"
                )));
            }
            (f, handles)
        } else {
            if entry.0.modules != ["main"] || entry.0.name != "main" {
                return Err(io::Error::other(format!(
                    "SDK entry {entry} has no function body"
                )));
            }
            let mut candidates: Vec<_> = own()
                .filter(|f| f.visibility.is_public())
                .filter_map(|f| p.place_registration_handles(f).map(|handles| (f, handles)))
                .collect();
            candidates.sort_unstable_by(|(a, _), (b, _)| a.path.cmp(&b.path));
            match candidates.as_slice() {
                [candidate] => *candidate,
                [] => {
                    return Err(io::Error::other(format!(
                        "{}@{} has no executable entry or public Runner Place registration",
                        self.package.name, self.package.version,
                    )));
                }
                _ => {
                    return Err(io::Error::other(format!(
                        "ambiguous Place registration; use --entry with one of: {}",
                        candidates
                            .iter()
                            .map(|(f, _)| f.path.to_string())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )));
                }
            }
        };
        let schema = schema(p, place, handles, own())?;
        let runner = p
            .function(&DefPath::from_full("runner@1/runner/launch_server").unwrap())
            .and_then(|launch| {
                p.index
                    .dependency_aliases(place.site.module, launch.site.module)
                    .find(|alias| {
                        p.index.symbols.find(alias).is_some_and(|name| {
                            p.index.is_dependency_alias(place.site.module, name)
                        })
                    })
            })
            .ok_or_else(|| {
                io::Error::other(format!("{entry} requires a visible Runner dependency"))
            })?;
        let fresh = |stem| {
            let mut name = format!("hirsel_sdk_{stem}");
            while p.index.symbols.find(&name).is_some() {
                name.push('_');
            }
            name
        };
        let mut path = place.path.clone();
        path.item_mut().name = fresh("describe");
        let args = fresh("args");
        let clock = fresh("clock");
        let source = format!(
            "pub fn {}({args}: core.Args, {clock}: core.Clock) -> core.Result[(), core.Exit] waits {{\n    \
             {runner}.launch_server({args}, {clock}, code.describe({}), code.describe({schema}),\n        \
             scoped fn() -> core.Result[(), core.Exit] {{ Error(core.Exit(status: 1u8)) }})\n}}\n",
            path.0.name, place.path.0.name,
        );
        self.entry = Some(Entry { path, source });
        Ok(())
    }
}

fn schema<'a>(
    p: &Program<'_>,
    place: &FnDecl,
    handles: TyId,
    functions: impl Iterator<Item = &'a FnDecl>,
) -> io::Result<String> {
    let matching = |f: &FnDecl| p.place_schema_handles(f) == Some(handles);
    let candidates: Vec<_> = functions
        .filter(|f| {
            f.visibility
                .visible_from(p.index, f.site.module, place.site.module)
        })
        .filter(|f| matching(f))
        .collect();
    if let Some(schema) = candidates
        .iter()
        .find(|f| f.site.module == place.site.module && f.path.0.name == "schema")
    {
        return Ok(schema.path.0.name.clone());
    }
    match candidates.as_slice() {
        [f] if f.site.module == place.site.module => Ok(f.path.0.name.clone()),
        [f] => Ok(f
            .path
            .0
            .modules
            .iter()
            .chain([&f.path.0.name])
            .cloned()
            .collect::<Vec<_>>()
            .join(".")),
        [] => Err(io::Error::other(format!(
            "Place registration {} requires a Store schema with the same handle type",
            place.path
        ))),
        _ => Err(io::Error::other(format!(
            "Place registration {} has multiple compatible Store schemas; name its schema `schema` in the same module",
            place.path
        ))),
    }
}
