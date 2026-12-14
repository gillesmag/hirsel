use hirsel_cli_args::{CompilerOption as Opt, Request};
use hirsel_core_driver::CheckProduct;
use hirsel_core_driver::diagnostics::interface::{Interface, interface};
use hirsel_core_driver::prelude::*;
use hirsel_core_ids::{DefPath, PackageId};
use hirsel_core_resolve::{DefinitionId, DefinitionKind};
use std::collections::{BTreeMap, BTreeSet};
use std::io;

enum Query {
    Interface,
    Foreign(DefPath, hirsel_core_driver::foreign_header::Print),
    Dependents(String),
    Unused,
}

pub(crate) struct Inspection {
    query: Query,
    transitive: bool,
    library: bool,
    module: Option<String>,
    filter: Option<String>,
    pub(crate) source_library: Option<&'static str>,
}

impl Inspection {
    pub(crate) fn read(invocation: &mut Request<Opt>) -> Result<Self, String> {
        use Opt::*;
        let mut queries = Vec::new();
        let mut transitive = false;
        let mut library = false;
        let mut module = None;
        let mut filter = None;
        let mut source_library = None;
        for option in invocation.options.extract_if(.., |option| {
            matches!(
                option,
                Interface
                    | ForeignHeader(..)
                    | ForeignAbi(..)
                    | Dependents(..)
                    | Unused
                    | Transitive
                    | InspectLibrary
                    | InspectStd
                    | InspectCore
                    | InspectModule(..)
                    | InspectFilter(..)
            )
        }) {
            match option {
                Interface => queries.push(Query::Interface),
                ForeignHeader(ref value) | ForeignAbi(ref value) => {
                    let path = DefPath::from_full(value)
                        .ok_or_else(|| format!("invalid foreign module path {value:?}"))?;
                    let print = if matches!(option, ForeignAbi(_)) {
                        hirsel_core_driver::foreign_header::Print::Abi
                    } else {
                        hirsel_core_driver::foreign_header::Print::Header
                    };
                    queries.push(Query::Foreign(path, print));
                }
                Dependents(value) => queries.push(Query::Dependents(value)),
                Unused => queries.push(Query::Unused),
                Transitive => transitive = true,
                InspectLibrary => library = true,
                InspectStd | InspectCore => {
                    let name = if option == InspectStd { "std" } else { "core" };
                    if source_library.replace(name).is_some() {
                        return Err("inspect takes one library selector: --core or --std".into());
                    }
                }
                InspectModule(value) => {
                    if module.replace(value).is_some() {
                        return Err("inspect takes at most one --module".into());
                    }
                }
                InspectFilter(value) => {
                    if filter.replace(value).is_some() {
                        return Err("inspect takes at most one --filter".into());
                    }
                }
                _ => unreachable!("only inspect options are extracted"),
            }
        }
        let query = match queries.len() {
            0 => Query::Interface,
            1 => queries.pop().unwrap(),
            _ => return Err("inspect takes at most one of --interface, --foreign-header, --foreign-abi, --dependents or --unused".into()),
        };
        let json = invocation.options.iter().any(|id| *id == Json);
        if json && !matches!(query, Query::Interface) {
            return Err("inspect --json requires --interface".into());
        }
        if module.is_some() && !matches!(query, Query::Interface) {
            return Err("inspect --module requires --interface".into());
        }
        if filter.is_some() && !matches!(query, Query::Interface) {
            return Err("inspect --filter requires --interface".into());
        }
        if transitive && !matches!(query, Query::Dependents(_)) {
            return Err("--transitive requires --dependents".into());
        }
        if library && !matches!(query, Query::Unused) {
            return Err("--library requires --unused".into());
        }
        if let Some(name) = source_library
            && invocation.positional.is_some()
        {
            return Err(format!(
                "inspect --{name} selects its sources through --libraries"
            ));
        }
        if source_library.is_some() && matches!(query, Query::Foreign(..)) {
            return Err(
                "inspect --foreign-header and --foreign-abi require a package with a foreign manifest".into(),
            );
        }
        if source_library.is_none()
            && !matches!(query, Query::Foreign(..))
            && invocation.positional.is_none()
        {
            if matches!(query, Query::Interface)
                && std::path::Path::new(hirsel_pkg::package_dir::MANIFEST).is_file()
            {
                invocation.positional = Some(".".into());
            } else {
                return Err(
                    "inspect requires a package directory, archive, dependency name, --core or --std"
                        .into(),
                );
            }
        }
        Ok(Self {
            query,
            transitive,
            library,
            module,
            filter,
            source_library,
        })
    }

    pub(crate) fn includes_tests(&self) -> bool {
        !matches!(self.query, Query::Interface | Query::Foreign(..))
    }

    pub(crate) fn foreign_module(
        &self,
    ) -> Option<(&DefPath, hirsel_core_driver::foreign_header::Print)> {
        match &self.query {
            Query::Foreign(path, print) => Some((path, *print)),
            _ => None,
        }
    }

    pub(crate) fn write(
        self,
        product: &CheckProduct,
        entry: Option<&DefPath>,
        minimum: Option<hirsel_core_ids::hirsel_version::Core>,
        json: bool,
    ) -> io::Result<()> {
        hirsel_core_ids::published::catch_io(|| {
            let package = entry.map_or_else(
                || hirsel_core_driver::package(self.source_library.unwrap_or("std")),
                |path| path.0.package.clone(),
            );
            if matches!(self.query, Query::Interface) {
                return write_interface(
                    interface(
                        product,
                        package,
                        self.module.as_deref(),
                        self.filter.as_deref(),
                    )?,
                    minimum,
                    json,
                );
            }
            let graph = Definitions::new(product, package);
            let paths = match self.query {
                Query::Dependents(name) => {
                    let definition = graph.resolve(&name)?;
                    graph.dependents(definition, self.transitive)
                }
                Query::Unused => graph.unused(entry, self.library),
                Query::Interface | Query::Foreign(..) => unreachable!(),
            };
            for path in paths {
                println!("{path}");
            }
            Ok(())
        })
    }
}

struct Definitions<'a> {
    product: &'a CheckProduct,
    package: PackageId,
    names: BTreeMap<DefPath, DefinitionId>,
}

impl<'a> Definitions<'a> {
    fn new(product: &'a CheckProduct, package: PackageId) -> Self {
        let names = product
            .index
            .definitions()
            .map(|(id, _)| (product.index.definition_path(id), id))
            .collect();
        Self {
            product,
            package,
            names,
        }
    }

    fn resolve(&self, name: &str) -> io::Result<DefinitionId> {
        use crate::definition_path;
        let refused = || definition_path::refusal(name, self.names.keys().cloned());
        if name.contains('@') {
            return definition_path::parse(name)
                .and_then(|path| self.names.get(&path).copied())
                .ok_or_else(refused);
        }
        let matches = |path: &&DefPath| {
            path.0.package == self.package
                && (!name.contains('/') && path.0.name == name
                    || path
                        .0
                        .modules
                        .iter()
                        .chain([&path.0.name])
                        .map(String::as_str)
                        .eq(name.split('/')))
        };
        let mut found = self.names.keys().filter(matches);
        let path = found.next().ok_or_else(refused)?;
        if found.next().is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("ambiguous definition: {name}; use its full path"),
            ));
        }
        Ok(self.names[path])
    }

    fn reads(&self, id: DefinitionId) -> impl Iterator<Item = DefinitionId> + '_ {
        self.product.definition_reads(id)
    }

    fn own_paths(&self, mut selected: impl FnMut(DefinitionId) -> bool) -> Vec<DefPath> {
        self.names
            .iter()
            .filter(|(path, id)| path.0.package == self.package && selected(**id))
            .map(|(path, _)| path.clone())
            .collect()
    }

    fn dependents(&self, definition: DefinitionId, transitive: bool) -> Vec<DefPath> {
        let mut users = BTreeMap::<_, Vec<_>>::new();
        for &user in self.names.values() {
            for read in self.reads(user) {
                users.entry(read).or_default().push(user);
            }
        }
        let direct = |id| users.get(&id).into_iter().flatten().copied();
        let users: BTreeSet<_> = if transitive {
            walk(direct(definition), direct)
        } else {
            direct(definition).collect()
        };
        self.own_paths(|id| id != definition && users.contains(&id))
    }

    fn unused(&self, entry: Option<&DefPath>, library: bool) -> Vec<DefPath> {
        let main = entry
            .and_then(|path| self.names.get(path))
            .copied()
            .filter(|&id| self.product.index.get(id).kind == DefinitionKind::Function);
        let mut roots = Vec::new();
        if library || main.is_none() {
            roots.extend(self.names.iter().filter_map(|(path, &id)| {
                (path.0.package == self.package
                    && self.product.index.get(id).visibility.is_public())
                .then_some(id)
            }));
        } else {
            roots.extend(main);
            roots.extend(
                self.product
                    .tests()
                    .filter(|path| path.0.package == self.package)
                    .filter_map(|path| self.names.get(path).copied()),
            );
        }
        let used = walk(roots, |id| self.reads(id));
        self.own_paths(|id| !used.contains(&id))
    }
}

fn walk<I: IntoIterator<Item = DefinitionId>>(
    roots: impl IntoIterator<Item = DefinitionId>,
    mut edges: impl FnMut(DefinitionId) -> I,
) -> BTreeSet<DefinitionId> {
    let mut pending: Vec<_> = roots.into_iter().collect();
    let mut visited = BTreeSet::new();
    while let Some(id) = pending.pop() {
        if visited.insert(id) {
            pending.extend(edges(id));
        }
    }
    visited
}

fn write_interface(
    interface: Interface<'_>,
    minimum: Option<hirsel_core_ids::hirsel_version::Core>,
    json: bool,
) -> io::Result<()> {
    if json {
        let mut env = hirsel_cli_output::Envelope::read("inspect");
        let mut result = serde_json::to_value(&interface)?;
        if let Some(minimum) = minimum {
            result["min_hirsel"] = minimum.to_string().into();
        }
        env.set_result(result);
        env.render(true);
    } else {
        if let Some(minimum) = minimum {
            println!("min_hirsel: {minimum}");
        }
        for module in interface.modules {
            if let Some(doc) = module.doc {
                println!(
                    "{}@{}/{}",
                    interface.package.name,
                    interface.package.version,
                    module.path.join("/")
                );
                for line in doc.lines() {
                    if line.is_empty() {
                        println!("  //!");
                    } else {
                        println!("  //! {line}");
                    }
                }
            }
            for item in module.items {
                println!("{}\t{}", item.definition, item.signature);
                if let Some(doc) = item.doc {
                    for line in doc.lines() {
                        if line.is_empty() {
                            println!("  ///");
                        } else {
                            println!("  /// {line}");
                        }
                    }
                }
            }
        }
    }
    Ok(())
}
