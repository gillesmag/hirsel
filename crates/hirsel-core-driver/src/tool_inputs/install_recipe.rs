use super::*;

/// Install the host linker and the target's link inputs.
pub(crate) fn install_recipe(
    kit: &Path,
    linker: &[u8],
    archive_bin: &Path,
    target: &str,
    root: &Path,
) -> io::Result<PathBuf> {
    #[derive(serde::Deserialize)]
    struct KitTarget {
        interpreter: String,
        #[serde(rename = "static")]
        static_pie: StaticPie,
        start: Vec<String>,
        unwind: String,
        unwind_script: String,
        libraries: Vec<String>,
        nonshared: String,
        end: Vec<String>,
    }
    #[derive(serde::Deserialize)]
    struct StaticPie {
        start: Vec<String>,
        libraries: Vec<String>,
        personality: String,
        end: Vec<String>,
    }
    /// The system stubs in a Mach-O link kit.
    #[derive(serde::Deserialize)]
    struct DarwinTarget {
        libraries: Vec<String>,
    }
    #[derive(serde::Deserialize)]
    struct KitManifest {
        targets: std::collections::BTreeMap<String, serde_json::Value>,
    }
    let manifest: KitManifest = serde_json::from_slice(&std::fs::read(kit.join("manifest.json"))?)
        .map_err(io::Error::other)?;
    let row = manifest.targets.get(target).cloned();
    let row = row.ok_or_else(|| io::Error::other("link kit has no installed target"))?;
    let placed = format!("link/kit/{target}");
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
    let mut native_foreign = None;
    let args = match target_kind.os() {
        Os::Linux => {
            let inputs = &serde_json::from_value::<KitTarget>(row).map_err(io::Error::other)?;
            let mut args = [
                "-pie",
                "--eh-frame-hdr",
                "--hash-style=gnu",
                "-z",
                "noexecstack",
            ]
            .map(str::to_owned)
            .to_vec();
            match target_kind.arch() {
                Arch::Aarch64 => args.push("--fix-cortex-a53-843419".into()),
                Arch::X86_64 => {}
            }
            let mut dynamic = args.clone();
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

            // Rust std's destructor registrar and glibc's thread-exit hook are
            // weak references. Extract the matching libc member on both targets.
            args.extend([
                "--undefined=__cxa_thread_atexit_impl".into(),
                "-static".into(),
                "--no-dynamic-linker".into(),
                "-z".into(),
                "text".into(),
            ]);
            let pie = &inputs.static_pie;
            for path in &pie.start {
                args.push(copy(path)?);
            }
            args.push(INPUT_MARKER.into());
            for path in pie
                .libraries
                .iter()
                .chain([&inputs.unwind, &pie.personality])
                .chain(&pie.end)
            {
                args.push(copy(path)?);
            }
            args
        }
        Os::Macos => {
            let mut args = ["-arch", "arm64"]
                .into_iter()
                .chain(target_kind.apple().unwrap().platform_version_args())
                .chain(["-adhoc_codesign", INPUT_MARKER])
                .map(str::to_owned)
                .collect::<Vec<_>>();
            args.extend(stubs(row)?);
            args
        }
        Os::Ios => stubs(row)?,
    };
    crate::installation::install_file(linker, &root.join(INSTALLED_LINKER), 0o755)?;
    let relative = Path::new("link").join(format!("{target}.json"));
    let installed = InstalledRecipe {
        schema: INSTALLED_RECIPE_SCHEMA,
        target: target.into(),
        args,
        native_foreign,
        archive_tools: archive_tools::install(archive_bin, root)?,
    };
    publish(&root.join("link"), &root.join(&relative), &installed)?;
    Ok(relative)
}

/// Hash the installed argv, resolved bundle files, and runtime. Resolve
/// relative paths only for the link so the key survives relocation.
pub(super) fn installed_toolchain(
    path: &Path,
    target: &str,
    runtime: &Path,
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
    let native_foreign = installed
        .native_foreign
        .as_deref()
        .map(resolve)
        .transpose()?;
    let archive = recorded(runtime, &host_tools()?)?;
    let toolchain = Toolchain {
        image: ContentHash::of_parts(
            "hirsel.installed-toolchain-image.v3",
            [crate::encode(&(
                recipe.identity,
                native_foreign.as_ref().map(|link| link.identity),
                &archive.content,
                &installed.archive_tools,
            ))?
            .as_slice()],
        ),
        runtime: runtime_identity(archive.content),
        environment: keyed_environment(&[]),
    };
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
        if arg.starts_with("link/kit/") {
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
                .filter(|arg| arg.starts_with("link/kit/"))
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
    let store = host_tools()?;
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
    let identity = ContentHash::of_parts(
        "hirsel.installed-link-recipe.v5",
        [crate::encode(&(
            INSTALLED_RECIPE_SCHEMA,
            target,
            Path::new(INSTALLED_LINKER),
            &linker.name,
            operands,
            placed,
            &closure.absent,
        ))?
        .as_slice()],
    );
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
        identity,
    })
}
