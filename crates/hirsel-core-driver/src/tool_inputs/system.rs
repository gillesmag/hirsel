use crate::foreign_archive::LinkArchives;
use crate::native::{NativeInputs, NativeOptions, key};
use crate::tool_inputs::{LinkRecipe, RecipeFile};
use hirsel_core_ir::release_recipe::ForeignLeaf;
use hirsel_core_layout::{ObjectFormat, Os, Target};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::{Arc, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SymbolKind {
    Function,
    Object,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct SystemSymbol {
    pub(crate) kind: SymbolKind,
    pub(crate) version: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct SystemLibrary {
    stub: String,
    pub(crate) symbols: BTreeMap<String, SystemSymbol>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct SystemInputs {
    pub(crate) base: Arc<BTreeMap<String, SystemSymbol>>,
    pub(crate) libraries: Arc<BTreeMap<String, SystemLibrary>>,
}

#[derive(Deserialize)]
struct ListedSymbol {
    kind: SymbolKind,
}

#[derive(Deserialize)]
struct List {
    symbols: BTreeMap<String, ListedSymbol>,
    soname: Option<String>,
}

#[derive(Deserialize)]
struct Glibc {
    targets: BTreeMap<String, BTreeMap<String, BTreeMap<String, ListedSymbol>>>,
}

fn symbols(
    rows: impl IntoIterator<Item = (String, ListedSymbol)>,
) -> BTreeMap<String, SystemSymbol> {
    let mut result = BTreeMap::new();
    for (name, entry) in rows {
        let Some((base, version)) = name.split_once('@') else {
            result.insert(
                name,
                SystemSymbol {
                    kind: entry.kind,
                    version: None,
                },
            );
            continue;
        };
        let version_name = version.trim_start_matches('@');
        let symbol = SystemSymbol {
            kind: entry.kind,
            version: Some(version_name.to_owned()),
        };
        result.insert(format!("{base}@{version_name}"), symbol.clone());
        if version.starts_with('@') {
            result.insert(base.to_owned(), symbol);
        }
    }
    result
}

fn libraries(lists: &[(&str, &str)]) -> Arc<BTreeMap<String, SystemLibrary>> {
    Arc::new(
        lists
            .iter()
            .map(|(name, list)| {
                let list: List = serde_json::from_str(list).expect("checked system list");
                let stub = list.soname.unwrap_or_else(|| format!("{name}.tbd"));
                (
                    (*name).to_owned(),
                    SystemLibrary {
                        stub,
                        symbols: symbols(list.symbols),
                    },
                )
            })
            .collect(),
    )
}

impl SystemInputs {
    pub(crate) fn for_target(target: &str) -> Self {
        static DARWIN: OnceLock<SystemInputs> = OnceLock::new();
        static IOS: OnceLock<SystemInputs> = OnceLock::new();
        static LINUX: OnceLock<BTreeMap<String, SystemInputs>> = OnceLock::new();
        match Target::from_triple(target) {
            Some(Target::Aarch64Darwin) => DARWIN
                .get_or_init(|| Self {
                    base: Arc::new(symbols(
                        serde_json::from_str::<List>(include_str!(
                            "../../../../tools/native-toolchain/darwin/libSystem.symbols"
                        ))
                        .expect("checked Darwin base list")
                        .symbols,
                    )),
                    libraries: libraries(&[
                        (
                            "AppKit",
                            include_str!(
                                "../../../../tools/native-toolchain/darwin/AppKit.symbols"
                            ),
                        ),
                        (
                            "ApplicationServices",
                            include_str!(
                                "../../../../tools/native-toolchain/darwin/ApplicationServices.symbols"
                            ),
                        ),
                        (
                            "AudioToolbox",
                            include_str!(
                                "../../../../tools/native-toolchain/darwin/AudioToolbox.symbols"
                            ),
                        ),
                        (
                            "Carbon",
                            include_str!(
                                "../../../../tools/native-toolchain/darwin/Carbon.symbols"
                            ),
                        ),
                        (
                            "CoreAudio",
                            include_str!(
                                "../../../../tools/native-toolchain/darwin/CoreAudio.symbols"
                            ),
                        ),
                        (
                            "CoreFoundation",
                            include_str!(
                                "../../../../tools/native-toolchain/darwin/CoreFoundation.symbols"
                            ),
                        ),
                        (
                            "CoreGraphics",
                            include_str!(
                                "../../../../tools/native-toolchain/darwin/CoreGraphics.symbols"
                            ),
                        ),
                        (
                            "CoreMedia",
                            include_str!(
                                "../../../../tools/native-toolchain/darwin/CoreMedia.symbols"
                            ),
                        ),
                        (
                            "CoreServices",
                            include_str!(
                                "../../../../tools/native-toolchain/darwin/CoreServices.symbols"
                            ),
                        ),
                        (
                            "CoreVideo",
                            include_str!(
                                "../../../../tools/native-toolchain/darwin/CoreVideo.symbols"
                            ),
                        ),
                        (
                            "Foundation",
                            include_str!(
                                "../../../../tools/native-toolchain/darwin/Foundation.symbols"
                            ),
                        ),
                        (
                            "GameController",
                            include_str!(
                                "../../../../tools/native-toolchain/darwin/GameController.symbols"
                            ),
                        ),
                        (
                            "IOKit",
                            include_str!("../../../../tools/native-toolchain/darwin/IOKit.symbols"),
                        ),
                        (
                            "Metal",
                            include_str!("../../../../tools/native-toolchain/darwin/Metal.symbols"),
                        ),
                        (
                            "QuartzCore",
                            include_str!(
                                "../../../../tools/native-toolchain/darwin/QuartzCore.symbols"
                            ),
                        ),
                        (
                            "ScreenCaptureKit",
                            include_str!(
                                "../../../../tools/native-toolchain/darwin/ScreenCaptureKit.symbols"
                            ),
                        ),
                        (
                            "objc",
                            include_str!("../../../../tools/native-toolchain/darwin/objc.symbols"),
                        ),
                    ]),
                })
                .clone(),
            Some(Target::X86_64Linux | Target::Aarch64Linux) => LINUX.get_or_init(|| {
                let glibc: Glibc = serde_json::from_str(include_str!(
                    "../../../../tools/native-toolchain/linux/glibc.symbols"
                ))
                .expect("checked glibc base list");
                let libraries = libraries(&[
                    (
                        "pipewire-0.3",
                        include_str!(
                            "../../../../tools/native-toolchain/linux/pipewire-0.3.symbols"
                        ),
                    ),
                    (
                        "vulkan",
                        include_str!("../../../../tools/native-toolchain/linux/vulkan.symbols"),
                    ),
                    (
                        "wayland-client",
                        include_str!(
                            "../../../../tools/native-toolchain/linux/wayland-client.symbols"
                        ),
                    ),
                    (
                        "xkbcommon",
                        include_str!("../../../../tools/native-toolchain/linux/xkbcommon.symbols"),
                    ),
                ]);
                glibc
                    .targets
                    .into_iter()
                    .map(|(name, rows)| {
                        (
                            name,
                            Self {
                                base: Arc::new(symbols(rows.into_values().flatten())),
                                libraries: libraries.clone(),
                            },
                        )
                    })
                    .collect()
            })[target]
                .clone(),
            Some(Target::Aarch64Ios | Target::Aarch64IosSim) => IOS
                .get_or_init(|| {
                    let darwin = Self::for_target(Target::Aarch64Darwin.triple());
                    let base =
                        include_str!("../../../../tools/native-toolchain/ios/libSystem.symbols")
                            .lines()
                            .map(str::trim)
                            .filter(|name| !name.is_empty() && !name.starts_with('#'))
                            .map(|name| (name.to_owned(), darwin.base[name].clone()))
                            .collect();
                    Self {
                        base: Arc::new(base),
                        libraries: Default::default(),
                    }
                })
                .clone(),
            None => Self::default(),
        }
    }

    pub(super) fn stub_name(&self, library: &str) -> Option<&str> {
        self.libraries.get(library).map(|row| row.stub.as_str())
    }
}

pub(crate) fn declared<'a>(
    target: &str,
    leaves: impl IntoIterator<Item = &'a ForeignLeaf>,
) -> BTreeSet<&'a str> {
    leaves
        .into_iter()
        .filter_map(|leaf| leaf.targets().iter().find(|row| row.target == target))
        .flat_map(|row| row.system.iter().map(String::as_str))
        .collect()
}

pub(crate) fn source_link(
    archives: &LinkArchives,
    inputs: &NativeInputs,
    options: &NativeOptions,
) -> io::Result<LinkRecipe> {
    let system = archives.system_libraries();
    archives
        .link_recipe(
            options.compiler,
            &inputs.recipe,
            inputs.toolchain.runtime,
            options.output_kind,
        )
        .with_system(&system)
}

impl LinkRecipe {
    pub(crate) fn with_system(&self, libraries: &BTreeSet<&str>) -> io::Result<Self> {
        if libraries.is_empty() {
            return Ok(self.clone());
        }
        let mut recipe = self.native_foreign.as_deref().unwrap_or(self).clone();
        // An ELF library that the archive declares is needed even if native
        // section GC leaves none of that library's imports in the final image.
        let target = Target::from_triple(&self.target)
            .ok_or_else(|| io::Error::other("no system stub target"))?;
        let macho = match target.object_format() {
            ObjectFormat::Elf => false,
            ObjectFormat::MachO => true,
        };
        if !macho {
            recipe
                .args
                .extend(["--push-state".into(), "--no-as-needed".into()]);
        }
        let mut selected: Vec<&RecipeFile> = Vec::new();
        for &library in libraries {
            let Some(file) = self.system_files.get(library) else {
                return Err(io::Error::other(format!(
                    "FFI-3: {library} has no installed system stub for {}",
                    self.target
                )));
            };
            let path = file
                .path
                .to_str()
                .ok_or_else(|| io::Error::other("non-UTF-8 system stub path"))?;
            if macho {
                // CoreFoundation may already occur among the runtime inputs.
                recipe.args.retain(|argument| argument != path);
                recipe.args.push("-needed_library".into());
            }
            recipe.args.push(path.to_owned());
            if !recipe.binaries.contains(&file.path) {
                recipe.binaries.push(file.path.clone());
                recipe.files.push(file.clone());
            }
            selected.push(file);
        }
        if !macho {
            recipe.args.push("--pop-state".into());
        }
        recipe.identity = key(
            "hirsel.system-link-recipe.v1",
            &(
                recipe.identity,
                libraries,
                selected.iter().map(|file| file.content).collect::<Vec<_>>(),
            ),
        )?;
        Ok(recipe)
    }
}

pub(crate) fn require_place(
    target: &str,
    libraries: &BTreeSet<&str>,
) -> Result<(), crate::code_admission::AdmissionError> {
    match (
        Target::from_triple(target).map(Target::os),
        libraries.first(),
    ) {
        (Some(Os::Linux), Some(library)) => {
            Err(crate::code_admission::AdmissionError::Refused(format!(
                "FFI-3: Linux Place reaches native code that declares system library {library}"
            )))
        }
        (Some(Os::Macos | Os::Ios) | None, _) | (Some(Os::Linux), None) => Ok(()),
    }
}
