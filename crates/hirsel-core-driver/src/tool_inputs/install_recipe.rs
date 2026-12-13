use super::kit_identity::{StaticTarget, elf_flags, installed_key};
use super::*;
use hirsel_config_schema::install_layout;

pub(crate) fn install_recipe(
    kit: &Path,
    linker: &[u8],
    archive_bin: &Path,
    target: &str,
    root: &Path,
) -> io::Result<PathBuf> {
    #[derive(serde::Deserialize)]
    struct LinuxTarget {
        #[serde(flatten)]
        static_link: StaticTarget,
        interpreter: String,
        start: Vec<String>,
        unwind_script: String,
        libraries: Vec<String>,
        nonshared: String,
        end: Vec<String>,
    }
    #[derive(serde::Deserialize)]
    struct DarwinTarget {
        libraries: Vec<String>,
    }
    #[derive(serde::Deserialize)]
    struct KitManifest {
        targets: BTreeMap<String, serde_json::Value>,
    }
    let manifest: KitManifest = serde_json::from_slice(&std::fs::read(kit.join("manifest.json"))?)
        .map_err(io::Error::other)?;
    let row = manifest.targets.get(target).cloned();
    let row = row.ok_or_else(|| io::Error::other("link kit has no installed target"))?;
    let system = SystemInputs::for_target(target);
    let placed = format!("{}/{target}", install_layout::LINK_KIT);
    let copy = |path: &str| -> io::Result<String> {
        let source = kit.join(target).join(kit_path(path)?);
        let relative = format!("{placed}/{path}");
        crate::installation::install_file(&std::fs::read(source)?, &root.join(&relative), 0o644)?;
        Ok(relative)
    };
    let stubs = |row| -> io::Result<Vec<String>> {
        serde_json::from_value::<DarwinTarget>(row)
            .map_err(io::Error::other)?
            .libraries
            .iter()
            .map(|path| copy(path))
            .collect()
    };
    let target_kind =
        Target::from_triple(target).ok_or_else(|| io::Error::other("no installed link target"))?;
    let stubs_by_name: BTreeMap<String, String> =
        serde_json::from_value(row["system"].clone()).map_err(io::Error::other)?;
    if !stubs_by_name.keys().eq(system.libraries.keys()) {
        return Err(io::Error::other(
            "link kit system stub names differ from the target lists",
        ));
    }
    let mut native_foreign = None;
    let args = match target_kind.os() {
        Os::Linux => {
            let inputs = &serde_json::from_value::<LinuxTarget>(row).map_err(io::Error::other)?;
            let mut dynamic = elf_flags(target_kind.arch());
            dynamic.extend(["-dynamic-linker".into(), inputs.interpreter.clone()]);
            for path in &inputs.start {
                dynamic.push(copy(path)?);
            }
            dynamic.push(INPUT_MARKER.into());
            dynamic.push(copy(&inputs.unwind_script)?);
            dynamic.push("--as-needed".into());
            for path in inputs
                .libraries
                .iter()
                .chain([&inputs.nonshared])
                .chain(&inputs.end)
            {
                dynamic.push(copy(path)?);
            }
            native_foreign = Some(dynamic);

            inputs.static_link.static_args(target_kind.arch(), copy)?
        }
        Os::Macos => {
            let mut args = ["-arch", "arm64"]
                .into_iter()
                .chain(target_kind.apple().unwrap().platform_version_args())
                .chain(["-adhoc_codesign", "-dead_strip_dylibs", INPUT_MARKER])
                .map(str::to_owned)
                .collect::<Vec<_>>();
            args.extend(stubs(row)?);
            args
        }
        Os::Ios => stubs(row)?,
    };
    let system = stubs_by_name
        .into_iter()
        .map(|(library, path)| {
            if Path::new(&path).file_name().and_then(OsStr::to_str) != system.stub_name(&library) {
                return Err(io::Error::other(format!(
                    "link kit has the wrong stub for {library}"
                )));
            }
            Ok((library, copy(&path)?))
        })
        .collect::<io::Result<_>>()?;
    crate::installation::install_file(linker, &root.join(INSTALLED_LINKER), 0o755)?;
    let relative = Path::new("link").join(format!("{target}.json"));
    let installed = InstalledRecipe {
        schema: INSTALLED_RECIPE_SCHEMA,
        target: target.into(),
        args,
        system,
        native_foreign,
        archive_tools: archive_tools::install(archive_bin, root)?,
    };
    publish(&root.join("link"), &root.join(&relative), &installed)?;
    Ok(relative)
}

/// Hash the installed argv, resolved bundle files, and runtime. Resolve
/// relative paths only for the link so the key survives relocation.
#[cfg(test)]
pub(super) fn installed_toolchain(
    path: &Path,
    target: &str,
    runtime: &Path,
) -> io::Result<(Toolchain, LinkRecipe)> {
    installed_toolchain_checked(path, target, runtime, None)
}

pub(super) fn installed_toolchain_checked(
    path: &Path,
    target: &str,
    runtime: &Path,
    expected: Option<ContentHash>,
) -> io::Result<(Toolchain, LinkRecipe)> {
    let refused = |what: String| {
        io::Error::other(format!(
            "the installation's link recipe {} {what}; reinstall the toolchain",
            path.display()
        ))
    };
    let bytes = std::fs::read(path).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            MissingInstalledLinkInput::at(path)
        } else {
            refused(format!("cannot be read: {error}"))
        }
    })?;
    let installed: InstalledRecipe =
        serde_json::from_slice(&bytes).map_err(|error| refused(format!("is damaged: {error}")))?;
    if installed.schema != INSTALLED_RECIPE_SCHEMA || installed.target != target {
        return Err(refused(format!(
            "is not a {target} recipe of this compiler"
        )));
    }
    let root = path
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| refused("has no installation around it".into()))?;
    let target_kind =
        Target::from_triple(target).ok_or_else(|| refused("names no target".into()))?;
    let format = target_kind.object_format();
    let linker = LinkEditor::installed(root.join(INSTALLED_LINKER), format);
    if !linker.path.is_file() {
        return Err(MissingInstalledLinkInput::at(&linker.path));
    }
    let resolve = |operands: &[String]| {
        resolve_operands(root, target, format, &linker, operands).map_err(|error| {
            if error
                .get_ref()
                .is_some_and(|inner| inner.is::<MissingInstalledLinkInput>())
            {
                error
            } else {
                refused(error.to_string())
            }
        })
    };
    let mut recipe = resolve(&installed.args)?;
    let mut native_foreign = installed
        .native_foreign
        .as_deref()
        .map(resolve)
        .transpose()?;
    if !installed.system.keys().eq(recipe.system.libraries.keys()) {
        return Err(refused("names the wrong system stubs".into()));
    }
    let host_tools = recipes()?;
    let real_root = root.canonicalize()?;
    let system_files: BTreeMap<_, _> = installed
        .system
        .iter()
        .map(|(library, relative)| {
            let path = root.join(kit_path(relative)?);
            if path.file_name().and_then(OsStr::to_str) != recipe.system.stub_name(library) {
                return Err(refused(format!("has the wrong system stub for {library}")));
            }
            let real = path.canonicalize().map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    MissingInstalledLinkInput::at(&path)
                } else {
                    error
                }
            })?;
            if !real.starts_with(&real_root) {
                return Err(refused(
                    "names a system stub outside the installation".into(),
                ));
            }
            Ok((library.clone(), recorded(&path, &host_tools)?))
        })
        .collect::<io::Result<_>>()?;
    let system_facts = system_files
        .iter()
        .map(|(name, file)| (name, &file.content))
        .collect::<Vec<_>>();
    let archive = recorded_input(runtime, &host_tools, expected)?;
    let toolchain = Toolchain {
        image: ContentHash::of_parts(
            "hirsel.installed-toolchain-image.v3",
            [crate::encode(&(
                recipe.identity,
                native_foreign.as_ref().map(|link| link.identity),
                &archive.content,
                &installed.archive_tools,
                system_facts,
                &recipe.system,
            ))?
            .as_slice()],
        ),
        runtime: runtime_identity(archive.content),
        environment: keyed_environment(&[]),
    };
    if let Some(dynamic) = &mut native_foreign {
        dynamic.system_files = system_files.clone();
    }
    recipe.system_files = system_files;
    recipe.native_foreign = native_foreign.map(Box::new);
    Ok((toolchain, recipe))
}

fn resolve_operands(
    root: &Path,
    target: &str,
    format: ObjectFormat,
    linker: &LinkEditor,
    operands: &[String],
) -> io::Result<LinkRecipe> {
    let mut args = Vec::new();
    for arg in operands {
        if install_layout::under(arg, install_layout::LINK_KIT) {
            let path = root.join(kit_path(arg)?);
            args.push(
                path.to_str()
                    .ok_or_else(|| io::Error::other("has a non-UTF-8 path"))?
                    .to_owned(),
            );
        } else {
            args.push(arg.clone());
        }
    }
    let closure = match format {
        ObjectFormat::Elf => hirsel_native_link::link_closure::closure(&args, INPUT_MARKER, true)
            .map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                MissingInstalledLinkInput::error(error.to_string())
            } else {
                error
            }
        })?,
        // ld64 searches nothing for this recipe: its files are its operands.
        ObjectFormat::MachO => {
            let files: Vec<PathBuf> = operands
                .iter()
                .filter(|arg| install_layout::under(arg, install_layout::LINK_KIT))
                .map(|arg| root.join(arg))
                .collect();
            hirsel_native_link::link_closure::Closure {
                binaries: files.clone(),
                files,
                absent: Vec::new(),
                directories: Vec::new(),
            }
        }
    };
    let mut paths = closure.files;
    paths.push(linker.path.clone());
    paths.extend(hirsel_host_tools::INSTALLED_LINKER_LIBRARY.map(|library| root.join(library)));
    let real_root = root.canonicalize()?;
    for path in &paths {
        match path.canonicalize() {
            Ok(real) if real.starts_with(&real_root) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(MissingInstalledLinkInput::at(path));
            }
            _ => return Err(io::Error::other("names inputs outside the installation")),
        }
    }
    let store = recipes()?;
    let files = paths
        .iter()
        .map(|path| recorded(path, &store))
        .collect::<io::Result<Vec<_>>>()?;
    // A relocated installation keeps its identity and its prebuilt objects.
    let placed = files
        .iter()
        .map(|file| {
            (
                file.path.strip_prefix(root).unwrap_or(&file.path),
                &file.content,
            )
        })
        .collect::<Vec<_>>();
    let absent = closure
        .absent
        .iter()
        .map(|path| path.strip_prefix(root).unwrap_or(path).to_owned())
        .collect::<Vec<_>>();
    let identity = installed_key(target, &linker.name, operands, &placed, &absent)?;
    Ok(LinkRecipe {
        native_foreign: None,
        schema: LINK_RECIPE_SCHEMA,
        target: target.into(),
        linker: linker.clone(),
        args,
        files,
        source_files: Vec::new(),
        absent: closure.absent,
        directories: closure.directories,
        binaries: closure.binaries,
        system: SystemInputs::for_target(target),
        system_files: BTreeMap::new(),
        identity,
    })
}
