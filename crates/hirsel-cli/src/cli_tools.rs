//! User formatting and explanations call the canonical syntax/spec libraries.
use hirsel_core_driver::diagnostics::DiagnosticPaths;
use hirsel_core_syntax::{
    Diagnostic, FormatAction, ParseMode, ResourceRefusal, Symbols, format_sources, format_verified,
    parse_bytes, source_inputs,
};
use hirsel_pkg::package_dir::MANIFEST;
use hirsel_pkg::package_manifest::{Manifest, Package, name};
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

pub fn format(paths: &[(PathBuf, ParseMode)], action: FormatAction) -> io::Result<i32> {
    let diagnostic_paths = DiagnosticPaths::from_env(false)?;
    let mut packages = BTreeMap::new();
    let mut inputs = source_inputs(paths)?;
    for (path, mode) in &mut inputs {
        if *mode == ParseMode::Source {
            *mode = package_source_mode(path, &mut packages)?;
        }
    }
    let report = format_sources(inputs, action)?;
    if report.files.is_empty() {
        let paths: Vec<_> = paths
            .iter()
            .map(|(path, _)| path.display().to_string())
            .collect();
        return Err(io::Error::other(format!(
            "no .hirsel sources in {}",
            paths.join(", ")
        )));
    }
    for path in &report.differing {
        println!("{}", path.display());
    }
    let mut resource = false;
    for refusal in &report.refused {
        let bytes = std::fs::read(&refusal.path)?;
        print_format_refusal(
            &diagnostic_paths,
            &refusal.path,
            Some(&refusal.path),
            &bytes,
            &refusal.diagnostics,
            refusal.resource_refusal.as_ref(),
        );
        resource |= refusal.resource_refusal.is_some();
    }
    Ok(if resource {
        2
    } else {
        i32::from(
            !report.refused.is_empty()
                || action == FormatAction::Check && !report.differing.is_empty(),
        )
    })
}

/// A source parses as its package reads it: the nearest enclosing manifest's
/// package decides whether the file is a foreign module (`Package::source_mode`).
/// A source outside any package, or under a workspace without a root package,
/// is ordinary source.
fn package_source_mode(
    path: &Path,
    packages: &mut BTreeMap<PathBuf, Option<Package>>,
) -> io::Result<ParseMode> {
    let path = std::path::absolute(path)?;
    for dir in path.ancestors().skip(1) {
        let manifest = dir.join(MANIFEST);
        if !packages.contains_key(dir) {
            if !manifest.is_file() {
                continue;
            }
            let bytes = std::fs::read(&manifest)?;
            let package = Manifest::parse(&bytes, &manifest)
                .map_err(io::Error::other)?
                .package;
            packages.insert(dir.to_owned(), package);
        }
        let Some(package) = &packages[dir] else {
            return Ok(ParseMode::Source);
        };
        let relative = path.strip_prefix(dir).map_err(io::Error::other)?;
        let file = relative
            .iter()
            .map(|part| part.to_str())
            .collect::<Option<Vec<_>>>()
            .map(|parts| parts.join("/"));
        return Ok(file.map_or(ParseMode::Source, |file| package.source_mode(&file)));
    }
    Ok(ParseMode::Source)
}

pub fn format_stdin(action: FormatAction, mode: ParseMode) -> io::Result<i32> {
    let paths = DiagnosticPaths::from_env(false)?;
    let mut bytes = Vec::new();
    io::stdin().lock().read_to_end(&mut bytes)?;
    let mut symbols = Symbols::default();
    let parsed = parse_bytes(&bytes, mode, &mut symbols);
    let Some(output) = format_verified(&parsed, mode, &mut symbols)? else {
        print_format_refusal(
            &paths,
            Path::new("<stdin>"),
            None,
            &bytes,
            &parsed.diagnostics,
            parsed.resource_refusal.as_ref(),
        );
        return Ok(if parsed.resource_refusal.is_some() {
            2
        } else {
            1
        });
    };
    if action == FormatAction::Check {
        return Ok(i32::from(output.as_bytes() != bytes));
    }
    hirsel_guard::output::stdout()
        .lock()
        .write_all(output.as_bytes())?;
    Ok(0)
}

fn print_format_refusal(
    paths: &DiagnosticPaths,
    label: &Path,
    disk_path: Option<&Path>,
    bytes: &[u8],
    diagnostics: &[Diagnostic],
    resource: Option<&ResourceRefusal>,
) {
    for diagnostic in diagnostics {
        let site = paths.render_span(label, disk_path, bytes, diagnostic.primary);
        eprintln!("{site}: {}: {}", diagnostic.rule, diagnostic.message);
    }
    if let Some(error) = resource {
        let site = paths.render_span(label, disk_path, bytes, error.site());
        eprintln!("{site}: resource: {error}");
    }
}

const GUIDES: &[(&str, &str)] = &[
    ("primer", include_str!("../../../docs/PRIMER.md")),
    ("first-day", include_str!("../../../docs/FIRST-DAY.md")),
    ("cookbook", include_str!("../../../docs/COOKBOOK.md")),
];

fn emit_explain_json(result: serde_json::Value) {
    let mut env = hirsel_cli_output::Envelope::read("explain");
    env.set_result(result);
    env.render(true);
}

pub fn explain(
    rule: Option<&str>,
    shape: Option<&str>,
    list: bool,
    json: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    if shape.is_some() && (list || rule.and_then(hirsel_core_diag::rule).is_none()) {
        return Err("explain --shape requires a specification rule".into());
    }
    if !list && let Some(&(name, text)) = GUIDES.iter().find(|(name, _)| Some(*name) == rule) {
        if json {
            emit_explain_json(serde_json::json!({"name": name, "text": text}));
        } else {
            print!("{text}");
        }
        return Ok(());
    }
    if rule == Some("debug-lines") && !list {
        let statement = "Native executable builds write detached DWARF. For build, run and test on ELF, --debug-lines on also embeds it. On macOS keep the UUID-matched .dSYM. The flag defaults to off for every profile and engine. The choice participates in the executable link cache identity. Both settings use the same object emission and keep failure-site symbols, source tables and file:line:column failure reports enabled. A line-only edit reuses existing native objects. With embedding enabled, the ELF link rebinds current debug coordinates.";
        if json {
            emit_explain_json(
                serde_json::json!({"option":"--debug-lines","default_dev":"off","default_release":"off","statement":statement}),
            );
        } else {
            println!("{statement}");
        }
        return Ok(());
    }
    if list {
        if rule.is_some() {
            return Err("explain --list takes no rule".into());
        }
        if json {
            emit_explain_json(serde_json::to_value(hirsel_core_diag::rules())?);
        } else {
            for rule in hirsel_core_diag::rules() {
                println!("{}: {}", rule.id, rule.title);
            }
        }
    } else {
        let id = rule.ok_or("explain requires a rule or --list")?;
        let Some(rule) = hirsel_core_diag::rule(id) else {
            if !library_known(id)
                && let Some(nearest) = nearest_rule(id)
            {
                return Err(format!(
                    "unknown rule `{id}`; did you mean `{nearest}`? (`hirsel explain {nearest}`)"
                )
                .into());
            }
            return explain_library(id, json);
        };
        let example = match shape {
            Some(shape) => hirsel_core_diag::example_for(rule.id, shape),
            None => hirsel_core_diag::example(rule.id),
        };
        if json {
            #[derive(serde::Serialize)]
            struct Explanation {
                #[serde(flatten)]
                rule: &'static hirsel_core_diag::Rule,
                #[serde(skip_serializing_if = "Option::is_none")]
                shape: Option<String>,
                #[serde(skip_serializing_if = "Option::is_none")]
                example: Option<&'static hirsel_core_diag::Example>,
            }
            emit_explain_json(serde_json::to_value(&Explanation {
                rule,
                shape: shape.map(str::to_owned),
                example,
            })?);
        } else {
            let spec_url = hirsel_core_driver::installation::spec_url(rule.spec_file, rule.anchor)?;
            println!(
                "{}: {}\n\n{}\n\n{}#{}\n{spec_url}",
                rule.id, rule.title, rule.statement, rule.spec_file, rule.anchor
            );
            if let Some(example) = example {
                println!(
                    "\nOne example ({})\n\n{}",
                    example.path,
                    example.source.trim_end()
                );
                println!("\nAsserted refusals\n\n{}", example.assertions.join("\n"));
            } else if let Some(shape) = shape {
                println!("\nNo asserted example for shape {shape:?}.");
            }
        }
    }
    Ok(())
}

/// The nearest catalogued rule for a misspelled ID, within the same edit-distance
/// threshold the driver uses for name suggestions.
fn nearest_rule(written: &str) -> Option<&'static str> {
    let written = written.to_lowercase();
    let limit = (written.chars().count() / 3).max(1);
    let mut best: Option<(usize, &'static str)> = None;
    for rule in hirsel_core_diag::rules() {
        let id = rule.id.to_lowercase();
        if written.chars().count().abs_diff(id.chars().count()) > limit {
            continue;
        }
        let distance = hirsel_core_driver::diagnostics::spelling_distance(&written, &id);
        if distance <= limit && best.is_none_or(|(best, _)| distance < best) {
            best = Some((distance, rule.id));
        }
    }
    best.map(|(_, id)| id)
}

/// The module path `explain_library` resolves a library name to.
fn library_module(name: &str) -> String {
    match name {
        "Args" => "args".to_owned(),
        "Bytes" => "core".to_owned(),
        _ => name
            .strip_prefix("std.")
            .or_else(|| name.strip_prefix("std/"))
            .or_else(|| name.strip_prefix("core."))
            .or_else(|| name.strip_prefix("core/"))
            .unwrap_or(name)
            .replace('.', "/"),
    }
}

/// Whether `explain_library` resolves `name` to a declared core or std module.
fn library_known(name: &str) -> bool {
    use hirsel_bundled::{SOURCES, STD_SOURCES};
    let module = library_module(name);
    let prefix = format!("{module}/");
    SOURCES
        .iter()
        .any(|&(_, path, _)| path == module || path.starts_with(&prefix))
        || STD_SOURCES
            .iter()
            .any(|&(_, path, _)| path == module || path.starts_with(&prefix))
}

fn explain_library(name: &str, json: bool) -> Result<(), Box<dyn std::error::Error>> {
    use hirsel_bundled::{SOURCES, STD_SOURCES};

    if let Some(operation) = name.strip_prefix("net.")
        && matches!(
            operation,
            "listen" | "connect" | "accept" | "recv_bounded" | "recv_ready" | "send_pair"
        )
    {
        return Err(format!(
            "unknown rule `{name}`; the socket operation is `host.{operation}`. See `hirsel inspect --core --module host --interface` or `hirsel explain NET-1`"
        ).into());
    }

    let normalized = library_module(name);
    let module = normalized.as_str();
    let prefix = format!("{module}/");
    let core = SOURCES
        .iter()
        .any(|&(_, path, _)| path == module || path.starts_with(&prefix));
    let std = STD_SOURCES
        .iter()
        .any(|&(_, path, _)| path == module || path.starts_with(&prefix));
    if !core && !std {
        return Err(format!(
            "unknown rule `{name}`; use `hirsel explain --list` for rule IDs or `hirsel inspect --core --interface` and `hirsel inspect --std --module <name> --interface` (or `--filter <text>`) for declarations"
        ).into());
    }
    let commands: Vec<String> = [
        (
            core,
            format!("hirsel inspect --core --module {module} --interface"),
        ),
        (
            std,
            format!("hirsel inspect --std --module {module} --interface"),
        ),
    ]
    .into_iter()
    .filter_map(|(present, command)| present.then_some(command))
    .collect();
    let rule = match module {
        "net" => Some("NET-1"),
        "args" => Some("PROG-3"),
        _ => None,
    };
    if json {
        emit_explain_json(
            serde_json::json!({"module": module, "commands": commands, "rule": rule}),
        );
    } else {
        println!("Declarations for `{name}`");
        for command in commands {
            println!("  {command}");
        }
        if let Some(rule) = rule {
            println!("  hirsel explain {rule}");
        }
    }
    Ok(())
}

const SCAFFOLD_GITIGNORE: &str = "program\n.hirsel-debug/\n";

// A gated document: see docs/gated-documents.txt.
const SCAFFOLD_AGENTS_MD: &str = include_str!("scaffold/AGENTS.md");

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Scaffold {
    Application,
    Library,
    Place,
}

#[path = "place_starter/mod.rs"]
pub(crate) mod place_starter;

pub(crate) fn new_package(target: &str, template: Scaffold) -> io::Result<()> {
    let (directory, package, version) = match target.split_once('/') {
        Some((host, _)) if host.contains('.') && host != "." && host != ".." => {
            if !name::scoped(target) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "invalid scoped package name `{target}`; expected HOST/NAME or HOST/TENANT/NAME"
                    ),
                ));
            }
            (target.rsplit_once('/').unwrap().1, target, "0.1.0")
        }
        _ => (target, "local/app", "1.0.0"),
    };
    let version = name::Version::parse(version).unwrap();
    let destination = Path::new(directory);
    scaffold(destination, template, package, &version)?;
    let dependencies: &[_] = if template == Scaffold::Place {
        &["jwtbind", "runner", "std", "store"]
    } else {
        &["std"]
    };
    hirsel_pkg::fs::atomic_write(
        &destination.join(hirsel_pkg::package_lock::NAME),
        hirsel_pkg_registry::package_lock::scaffold(package, version, dependencies).as_bytes(),
    )?;
    print_scaffold_summary(directory, template);
    Ok(())
}

pub(crate) fn new_package_minimum() -> io::Result<hirsel_core_ids::hirsel_version::Core> {
    let running = hirsel_pkg::installed::running_version()?;
    Ok(running
        .new_package_minimum()
        .max(hirsel_pkg::package_content::encoding_first_reader()))
}

fn scaffold_manifest(
    name: &str,
    version: &name::Version,
    sources: impl Iterator<Item = &'static str>,
    stdout: bool,
) -> io::Result<String> {
    use std::fmt::Write;
    let minimum = new_package_minimum()?;
    let mut manifest = format!(
        "pkg_v1.Package(\n    name: \"{name}\", version: \"{version}\", min_hirsel: \"{minimum}\", charge: ChargeV1,\n    sources: [\n",
    );
    for file in sources {
        let module = file.strip_suffix(".hirsel").unwrap();
        writeln!(manifest, "        ({file:?}, {module:?}),").unwrap();
    }
    manifest.push_str("    ],\n    dependencies: [(\"std\", Toolchain(package: \"std\", major: 1, authority: []))],\n");
    if stdout {
        manifest.push_str("    program: Some(Program(grants: Some([Stdout]))),\n");
    }
    manifest.push_str("    tests: Some(Tests(sources: [(\"tests.hirsel\", \"tests\")], root_limit: Some(67108864), grants: [], runs: [])),\n)\n");
    Ok(manifest)
}

/// Scaffold a Hirsel package into a new or existing directory without clobbering existing files.
fn scaffold(
    directory: &Path,
    template: Scaffold,
    name: &str,
    version: &name::Version,
) -> io::Result<()> {
    use std::io::Write;
    let exists = match std::fs::metadata(directory) {
        Ok(meta) if meta.is_dir() => true,
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!(
                    "{} already exists and is not a directory",
                    directory.display()
                ),
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error),
    };
    let mount = crate::host::wsl_storage::destination(directory);
    check_place_mount(directory, template, mount)?;
    let place = (template == Scaffold::Place)
        .then(|| place_starter::Starter::new(name, version))
        .transpose()?;
    let mount = if exists {
        mount
    } else {
        std::fs::create_dir_all(directory)?;
        let opened = crate::host::wsl_storage::destination(directory);
        check_place_mount(directory, template, opened)?;
        opened.or(mount)
    };
    if let Some(kind) = mount {
        eprintln!(
            "warning: {} is on a Windows-backed WSL mount ({kind}). Use ~/src on the distro filesystem for Hirsel projects.",
            directory.display()
        );
    }
    let library = template == Scaffold::Library;
    let main = if library {
        "pub fn main() -> Result[(), Exit] {\n    if lib.answer() == 42 {\n        Ok(())\n    } else {\n        Error(Exit(status: 1))\n    }\n}\n"
    } else {
        r#"pub fn main(out: Stdout) -> Result[(), WriteError] waits {
    stdout.write(out, "Hello, Hirsel!\n")
}

pub fn twice(n: u64) -> u64 {
    n + n
}
"#
    };
    let lib = "pub fn answer() -> u64 {\n    42\n}\n";
    let test = if library {
        "@test\nfn test_answer() -> Result[(), ()] {\n    assert(lib.answer() == 42)\n    Ok(())\n}\n"
    } else {
        "@test\nfn test_twice() -> Result[(), ()] {\n    assert(main.twice(21) == 42)\n    Ok(())\n}\n"
    };
    let sources = ["main.hirsel"]
        .into_iter()
        .chain(library.then_some("lib.hirsel"));
    let manifest = scaffold_manifest(name, version, sources, template == Scaffold::Application)?;
    let basic: Vec<(&str, &str)> = [
        (hirsel_pkg::package_dir::MANIFEST, manifest.as_str()),
        ("main.hirsel", main),
        ("tests.hirsel", test),
    ]
    .into_iter()
    .chain(library.then_some(("lib.hirsel", lib)))
    .collect();
    let required = match &place {
        Some(starter) => starter.files(),
        None => basic,
    };
    for name in required
        .iter()
        .map(|(name, _)| *name)
        .chain(place.as_ref().map(|_| place_starter::ISSUER_KEY))
    {
        if directory.join(name).exists() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!(
                    "refusing to overwrite existing `{name}` in {}",
                    directory.display()
                ),
            ));
        }
    }
    if let Some(starter) = &place {
        std::fs::create_dir_all(directory.join("web/dist"))?;
        starter.write_key(directory)?;
    }
    for (name, source) in required {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(directory.join(name))?
            .write_all(source.as_bytes())?;
    }
    for (name, content) in [
        (
            ".gitignore",
            if template == Scaffold::Place {
                place_starter::GITIGNORE
            } else {
                SCAFFOLD_GITIGNORE
            },
        ),
        ("AGENTS.md", SCAFFOLD_AGENTS_MD),
    ] {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(directory.join(name))
        {
            Ok(mut file) => file.write_all(content.as_bytes())?,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn check_place_mount(directory: &Path, template: Scaffold, mount: Option<&str>) -> io::Result<()> {
    if template == Scaffold::Place
        && let Some(kind) = mount
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "Cannot create a Place at {} on a Windows-backed WSL mount ({kind}). Create it under ~/src on the distro filesystem.",
                directory.display()
            ),
        ));
    }
    Ok(())
}

fn print_scaffold_summary(directory: &str, template: Scaffold) {
    println!(
        "Created {} at {directory}",
        match template {
            Scaffold::Library => "library with example main",
            Scaffold::Application => "application",
            Scaffold::Place => "Runner Place",
        }
    );
    println!("\nNext steps:");
    if directory != "." && directory != "./" {
        println!("  cd {directory}");
    }
    if template == Scaffold::Place {
        println!("  hirsel dev");
        println!("  Open the sign-in link printed by dev.");
    } else {
        println!("  hirsel check");
        println!("  hirsel run");
        println!("  hirsel test");
    }
}

#[cfg(test)]
#[path = "cli_dx_tests.rs"]
mod cli_dx_tests;
