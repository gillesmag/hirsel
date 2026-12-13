use crate::discovery_http::{RegistryOrigin, network};
use crate::docs::cli::attach_overlay_warnings;
use crate::docs::library::{Authority, LocalLibraries, LocalModule, PackageFacts};
use crate::docs::overlay::{DocOrigin, LockedDependency, load_dependencies};
use crate::docs::store::{DocsError, VerifiedSidecar};
use crate::search::{compact_signature, docs_failure, line, refused, render};
use hirsel_cli_args::{InfoOption, Request};
use hirsel_cli_output::{Diagnostic, DiagnosticKind, Envelope, Failure, RefusalCode};
use hirsel_core_driver::{CheckRequest, Driver, PackageProduct};
use hirsel_core_ids::CompilerIdentity;
use hirsel_pkg::installed::InstalledPackages;
use hirsel_pkg::package_content::Id;
use hirsel_pkg::package_lock::Mode;
use hirsel_pkg::package_manifest::name::{self, Version};
use hirsel_pkg::package_workspace::Workspace;
use hirsel_pkg_registry::package_lock::Lock;
use hirsel_pkg_registry::package_resolve::Resolution;
use hirsel_pkg_registry::package_sources::PackageSources;
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

struct Options<'a> {
    target: &'a str,
    module: Option<String>,
    interface: bool,
    authority: bool,
    deps: bool,
    source: Option<&'a str>,
    origin: RegistryOrigin,
}

impl<'a> Options<'a> {
    fn read(request: &'a Request<InfoOption>) -> Result<Self, Failure> {
        let target = request
            .positional
            .as_deref()
            .filter(|target| !target.is_empty())
            .ok_or_else(|| Failure::input("target", "info requires TARGET"))?;
        let mut origin = None;
        let mut module = None;
        let mut interface = false;
        let mut authority = false;
        let mut deps = false;
        let mut source = None;
        for option in &request.options {
            match option {
                InfoOption::Interface => interface = true,
                InfoOption::InfoModule(path) => module = Some(normalize_module(path)?),
                InfoOption::InfoAuthority => authority = true,
                InfoOption::InfoDeps => deps = true,
                InfoOption::InfoSource(path) => {
                    if !valid_source_path(path) {
                        return Err(Failure::input(
                            "source",
                            "expected a package-relative source path",
                        ));
                    }
                    source = Some(path.as_str());
                }
                InfoOption::DiscoveryOrigin(raw) => origin = Some(raw.as_str()),
                InfoOption::Json => {}
            }
        }
        if source.is_some() && (interface || authority || deps || module.is_some()) {
            return Err(Failure::input(
                "source",
                "--source cannot be combined with --interface, --module, --authority or --deps",
            ));
        }
        Ok(Self {
            target,
            module,
            interface,
            authority,
            deps,
            source,
            origin: RegistryOrigin::parse(origin)?,
        })
    }

    fn remote(&self) -> Result<Value, Failure> {
        let (identity, version) = registry_target(self.target).ok_or_else(|| {
            Failure::input(
                "target",
                "expected SCOPE/NAME@MAJOR or SCOPE/NAME@MAJOR/VERSION",
            )
        })?;
        let mut arguments = json!({"identity": identity});
        if let Some(version) = version {
            arguments["version"] = json!(version);
        }
        let tool = if let Some(path) = self.source {
            arguments["path"] = json!(path);
            "source"
        } else {
            if self.interface {
                arguments["include_interface"] = json!(true);
            }
            if let Some(module) = &self.module {
                arguments["module"] = json!(module);
            }
            "info"
        };
        let reply = self.origin.post::<Value>(tool, &arguments)?;
        let valid = if let Some(path) = self.source {
            reply.body["path"].as_str() == Some(path) && reply.body["source"].is_string()
        } else {
            reply.body["identity"].as_str() == Some(identity)
                && reply.body["version"].is_string()
                && version.is_none_or(|version| reply.body["version"] == version)
                && reply.body["authority"].is_object()
        };
        if !valid {
            return Err(network(
                "registry response did not contain the requested card",
            ));
        }
        Ok(reply.body)
    }
}

pub(crate) fn parse_identity(identity: &str) -> Option<Id> {
    let (name, major) = identity.split_once('@')?;
    name::scoped(name).then_some(())?;
    package_id(name, major)
}

fn package_id(name: &str, major: &str) -> Option<Id> {
    let number: u32 = major.parse().ok()?;
    (major == number.to_string()).then(|| Id {
        name: name.into(),
        major: number,
    })
}

fn registry_target(target: &str) -> Option<(&str, Option<&str>)> {
    let (name, release) = target.split_once('@')?;
    let (major, version) = release
        .split_once('/')
        .map_or((release, None), |(m, v)| (m, Some(v)));
    let identity = target.get(..name.len() + 1 + major.len())?;
    let id = parse_identity(identity)?;
    if let Some(version) = version
        && Version::parse(version)?.major != id.major
    {
        return None;
    }
    Some((identity, version))
}

fn normalize_module(path: &str) -> Result<String, Failure> {
    let module = path.replace('.', "/");
    if module.split('/').all(name::identifier) {
        Ok(module)
    } else {
        Err(Failure::input(
            "module",
            "expected a module path such as json or sim/fs",
        ))
    }
}

fn valid_source_path(path: &str) -> bool {
    !path.contains('\\')
        && path
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..") && !part.chars().any(char::is_control))
}

pub(crate) fn run(compiler: CompilerIdentity, request: Request<InfoOption>) -> i32 {
    let machine = request.options.contains(&InfoOption::Json);
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let (mut env, human) = execute(&request, &cwd, compiler, VerifiedSidecar::open_current);
    render(&mut env, machine, human)
}

pub(crate) fn execute(
    request: &Request<InfoOption>,
    cwd: &Path,
    compiler: CompilerIdentity,
    sidecar: impl FnOnce() -> Result<VerifiedSidecar, DocsError>,
) -> (Envelope, String) {
    let mut env = Envelope::read("info");
    let options = match Options::read(request) {
        Ok(options) => options,
        Err(failure) => return refused(env, failure),
    };
    let card = if options.target.contains('@') {
        options.remote()
    } else {
        local_card(&mut env, &options, cwd, compiler, sidecar())
    };
    match card {
        Ok(card) => {
            let human = format_info(&options, &card);
            env.set_result(card);
            (env, human)
        }
        Err(failure) => refused(env, failure),
    }
}

fn local_card(
    env: &mut Envelope,
    options: &Options<'_>,
    cwd: &Path,
    compiler: CompilerIdentity,
    sidecar: Result<VerifiedSidecar, DocsError>,
) -> Result<Value, Failure> {
    let (target, qualified) = options
        .target
        .split_once('.')
        .map_or((options.target, None), |(package, module)| {
            (package, Some(module))
        });
    if !name::identifier(target) {
        return Err(Failure::input(
            "target",
            "expected a toolchain package, module or dependency alias",
        ));
    }
    let qualified = qualified.map(normalize_module).transpose()?;
    let module = match (qualified.as_deref(), options.module.as_deref()) {
        (Some(a), Some(b)) if a != b => {
            return Err(Failure::input(
                "module",
                "qualified target and --module select different modules",
            ));
        }
        (Some(module), _) | (_, Some(module)) => Some(module),
        _ => None,
    };
    let overlay = if matches!(target, "core" | "std") {
        Default::default()
    } else {
        load_dependencies(cwd, None, Some((target, options.source)))
    };
    attach_overlay_warnings(env, &overlay.warnings);
    let index = sidecar
        .as_ref()
        .map_err(Clone::clone)
        .and_then(VerifiedSidecar::load_index);
    let (index, sidecar_error) = match index {
        Ok(index) => (Some(index), None),
        Err(error) => (None, Some(error)),
    };
    let local = LocalLibraries {
        index,
        overlay,
        sidecar_error,
    };
    let modules = local.modules();
    let builtin = modules.iter().find(|row| {
        row.alias.is_none()
            && row
                .identity
                .split_once('@')
                .is_some_and(|(name, _)| name == target)
    });
    if let Some(row) = builtin {
        if let Some(path) = options.source {
            return builtin_source(row.identity, path);
        }
        let sidecar = sidecar.map_err(|error| docs_failure(&error))?;
        let interfaces = sidecar
            .load_section("symbols")
            .map_err(|error| docs_failure(&error))?
            .interfaces;
        let interface = interfaces.get(row.identity);
        return built_in_card(row, &modules, module, interface);
    }
    if let Some(dep) = local.overlay.dependencies.get(target) {
        if let Some(path) = options.source {
            return local
                .overlay
                .source
                .as_ref()
                .map(|source| json!({"path": path, "source": source}))
                .ok_or_else(|| {
                    missing(&format!("source file {path:?} was not found in {target}"))
                });
        }
        return locked_card(env, cwd, compiler, target, dep, &modules, module);
    }
    if let Some(error) = &local.sidecar_error
        && matches!(target, "std" | "core")
    {
        return Err(docs_failure(error));
    }
    Err(missing(&format!(
        "no local package or locked dependency named {target}"
    )))
}

fn built_in_card(
    package: &LocalModule<'_>,
    all_modules: &[LocalModule<'_>],
    selection: Option<&str>,
    interface: Option<&Value>,
) -> Result<Value, Failure> {
    let modules = select_modules(all_modules, package.identity, None, selection)?;
    let authorities: Vec<_> = modules.iter().map(|row| row.authority()).collect();
    let authority = Authority::combine(authorities.iter());
    let selected = modules.iter().map(|row| row.name).collect::<Vec<_>>();
    let description =
        selection.and_then(|_| modules.first().map(|row| row.record.summary.as_str()));
    let (checked_interface, module_docs) =
        project_interface(interface, &selected, package.identity);
    Ok(json!({
        "origin": "builtin",
        "identity": package.identity,
        "version": package.package.map_or_else(|| format!("{}.0.0", package.identity.split_once('@').map_or("1", |(_, major)| major)), |p| p.version.clone()),
        "description": description,
        "authority": authority,
        "modules": selected,
        "module_docs": module_docs,
        "checked_interface": checked_interface,
        "dependencies": package.package.map(|p| &p.dependencies),
        "deps_count": package.package.map(|p| p.dependencies.len()),
        "install": null,
    }))
}

fn locked_card(
    env: &mut Envelope,
    cwd: &Path,
    compiler: CompilerIdentity,
    alias: &str,
    dependency: &LockedDependency,
    all_modules: &[LocalModule<'_>],
    selection: Option<&str>,
) -> Result<Value, Failure> {
    let DocOrigin::Dependency {
        package,
        version,
        root,
        ..
    } = &dependency.origin
    else {
        return Err(missing("locked dependency is unavailable"));
    };
    let modules = select_modules(all_modules, package, Some(alias), selection)?;
    let selected = modules.iter().map(|row| row.name).collect::<Vec<_>>();
    let (interface, authority) = match check_locked(cwd, compiler, alias, dependency, &selected) {
        Ok((interface, authority)) => (Some(interface), authority),
        Err(error) => {
            let mut diagnostic = Diagnostic::warning(
                DiagnosticKind::Runtime,
                RefusalCode::PackageCheckFailed,
                error,
            );
            diagnostic.field = Some(alias.into());
            env.diagnostics.push(diagnostic);
            (None, Authority::UNKNOWN)
        }
    };
    let (checked_interface, module_docs) = project_interface(interface.as_ref(), &selected, alias);
    Ok(json!({
        "origin": "locked",
        "identity": package,
        "version": version,
        "root": root,
        "description": dependency.description,
        "authority": authority,
        "modules": selected,
        "module_docs": module_docs,
        "checked_interface": checked_interface,
        "dependencies": dependency.dependencies,
        "deps_count": dependency.dependencies.len(),
        "install": null,
    }))
}

fn check_locked(
    cwd: &Path,
    compiler: CompilerIdentity,
    alias: &str,
    dependency: &LockedDependency,
    modules: &[&str],
) -> Result<(Value, Authority), String> {
    let check = || -> Result<_, Box<dyn std::error::Error>> {
        let DocOrigin::Dependency {
            package: identity,
            root,
            ..
        } = &dependency.origin
        else {
            return Err("expected a direct locked dependency".into());
        };
        let workspace = Workspace::discover_for(cwd, false)?.ok_or("no workspace manifest")?;
        let head = workspace.selected()?;
        let bound = workspace.members[head]
            .aliases
            .get(alias)
            .ok_or("dependency alias changed")?
            .clone();
        if bound.to_string() != *identity {
            return Err("dependency identity changed".into());
        }
        let store =
            PackageSources::with_transport(dependency.store.clone(), Mode::FROZEN.transport())?;
        let resolution = Resolution::resolve(workspace, store, true)?;
        Lock::compare(&resolution, Mode::FROZEN)?;
        if let Some(expected) = root
            && resolution
                .published
                .get(&bound)
                .is_none_or(|root| root.to_string() != *expected)
        {
            return Err("the locked dependency root changed".into());
        }
        let app = resolution.package_dir(
            &bound,
            false,
            hirsel_core_driver::installation::installed_packages,
        )?;
        let store = hirsel_config_schema::user_config::compiler_store()?;
        let request = CheckRequest::from_app(app, None, &store)?;
        let product = Driver::for_package_check(compiler).check_for_authority(request)?;
        if !product.accepted() {
            return Err("the locked sources did not pass compiler checking".into());
        }
        let package = bound.compiler_id();
        let interface = hirsel_core_driver::diagnostics::interface::unfiltered_interface(
            &product,
            package.clone(),
        )?;
        let facts = PackageFacts::checked(
            String::new(),
            product.authority_cards().get(&package),
            Vec::new(),
        );
        let authority = Authority::combine(facts.exports.iter().filter_map(|(name, authority)| {
            let module = name.rsplit_once('/').map_or(alias, |(module, _)| module);
            modules.contains(&module).then_some(authority)
        }));
        Ok((serde_json::to_value(interface)?, authority))
    };
    check().map_err(|error| format!("could not check {alias} offline: {error}"))
}

fn select_modules<'a>(
    modules: &'a [LocalModule<'a>],
    identity: &str,
    alias: Option<&str>,
    selection: Option<&str>,
) -> Result<Vec<&'a LocalModule<'a>>, Failure> {
    let selected: Vec<_> = modules
        .iter()
        .filter(|row| {
            row.identity == identity
                && row.alias == alias
                && selection.is_none_or(|selection| row.name == selection)
        })
        .collect();
    if let Some(module) = selection
        && selected.is_empty()
    {
        return Err(missing(&format!("{identity} has no module {module}")));
    }
    Ok(selected)
}

fn project_interface(
    interface: Option<&Value>,
    modules: &[&str],
    display_root: &str,
) -> (Option<Vec<Value>>, Value) {
    let mut docs = serde_json::Map::new();
    let exports = interface
        .and_then(|interface| interface["modules"].as_array())
        .map(|interface| {
            let mut exports = Vec::new();
            let root = display_root
                .split_once('@')
                .map_or(display_root, |(root, _)| root);
            for module in interface {
                let Some(path) = module["path"].as_array() else {
                    continue;
                };
                let mut path = path
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("/");
                if path.is_empty() {
                    path = root.into();
                }
                if !modules.contains(&path.as_str()) {
                    continue;
                }
                if let Some(doc) = module["doc"].as_str() {
                    docs.insert(path.clone(), Value::from(doc));
                }
                for item in module["items"].as_array().into_iter().flatten() {
                    exports.push(json!({
                        "module_path": path,
                        "name": item["name"],
                        "definition": item["definition"],
                        "signature": item["signature"],
                        "item": item,
                    }));
                }
            }
            exports
        });
    (exports, Value::Object(docs))
}

fn builtin_source(identity: &str, path: &str) -> Result<Value, Failure> {
    let (name, major) = identity
        .split_once('@')
        .ok_or_else(|| missing("invalid built-in package"))?;
    let content = match name {
        "core" | "std" => {
            let root = Path::new(".");
            let package = if name == "std" {
                PackageProduct::bundled_std_manifest(root)
            } else {
                PackageProduct::bundled_manifest(root)
            };
            package
                .sources
                .iter()
                .find(|file| file.package_path.as_deref() == Some(path))
                .map(|file| file.read())
                .transpose()
                .map_err(Failure::io)?
        }
        _ => {
            let id = package_id(name, major).ok_or_else(|| missing("invalid toolchain package"))?;
            let content =
                InstalledPackages::read(&id, hirsel_core_driver::installation::installed_packages)
                    .map_err(Failure::io)?;
            content.files.get(path).map(|file| file.bytes.clone())
        }
    };
    let content = content
        .ok_or_else(|| missing(&format!("source file {path:?} was not found in {identity}")))?;
    let source = std::str::from_utf8(&content).map_err(|error| Failure::input("source", error))?;
    Ok(json!({"path": path, "source": source}))
}

fn missing(message: &str) -> Failure {
    Failure::negative(RefusalCode::MissingFile, message)
}

fn format_info(options: &Options<'_>, card: &Value) -> String {
    if let Some(source) = card["source"].as_str() {
        let mut out: String = source
            .chars()
            .flat_map(|ch| {
                if ch.is_control() && !matches!(ch, '\n' | '\t') {
                    ch.escape_default().collect::<Vec<_>>()
                } else {
                    vec![ch]
                }
            })
            .collect();
        if !out.ends_with('\n') {
            out.push('\n');
        }
        return out;
    }
    let mut out = format!(
        "{}  {}\n",
        line(card["identity"].as_str().unwrap_or(options.target)),
        line(card["version"].as_str().unwrap_or(""))
    );
    if let Some(description) = card["description"].as_str() {
        writeln!(out, "  {}", line(description)).unwrap();
    }
    if options.authority || !options.deps && !options.interface {
        let authority = &card["authority"];
        let verdict = &authority["verdict"];
        let label = verdict.as_str().unwrap_or("unknown");
        let kinds = if verdict.is_array() {
            strings(verdict, "+")
        } else {
            strings(&authority["kinds"], "+")
        };
        let label = if kinds.is_empty() || matches!(label, "conditional" | "pure") {
            line(label)
        } else {
            kinds
        };
        writeln!(out, "  authority: {label}").unwrap();
    }
    if let Some(install) = card["install"].as_str() {
        writeln!(out, "  install: {}", line(install)).unwrap();
    }
    if options.deps {
        if let Some(count) = card["deps_count"].as_u64() {
            let dependencies = strings(&card["dependencies"], ", ");
            if dependencies.is_empty() {
                writeln!(out, "  dependencies: {count}").unwrap();
            } else {
                writeln!(out, "  dependencies ({count}): {dependencies}").unwrap();
            }
        }
        if let Some(count) = card["dependents_count"].as_u64() {
            writeln!(out, "  dependents: {count}").unwrap();
        }
    }
    if options.interface || options.module.is_some() || !options.authority && !options.deps {
        let modules = strings(&card["modules"], ", ");
        if !modules.is_empty() {
            writeln!(out, "  modules: {modules}").unwrap();
        }
        if let Some(interface) = card["checked_interface"].as_array() {
            let cap = if options.interface {
                interface.len()
            } else {
                6
            };
            writeln!(out, "  exports ({}):", interface.len()).unwrap();
            for export in interface.iter().take(cap) {
                if let Some(signature) = export["signature"].as_str() {
                    writeln!(out, "    {}", compact_signature(signature)).unwrap();
                }
            }
        }
        if card["interface_truncated"] == true {
            out.push_str("  interface truncated by the registry\n");
        }
    }
    out
}

fn strings(value: &Value, glue: &str) -> String {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(line)
        .collect::<Vec<_>>()
        .join(glue)
}
