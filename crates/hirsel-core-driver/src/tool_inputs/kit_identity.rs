//! The canonical installed ELF arguments and identities used by the installer and build.
use hirsel_core_ids::{ContentHash, encoding};
use hirsel_core_layout::Arch;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

pub(crate) const INPUT_MARKER: &str = "__HIRSEL_LINK_INPUTS__";
pub(crate) const INSTALLED_RECIPE_SCHEMA: u32 = 4;
pub(crate) const INSTALLED_LINKER: &str = "bin/ld.lld";

#[derive(serde::Deserialize)]
pub(crate) struct StaticTarget {
    #[serde(rename = "static")]
    static_pie: StaticPie,
    unwind: String,
}
#[derive(serde::Deserialize)]
struct StaticPie {
    start: Vec<String>,
    libraries: Vec<String>,
    personality: String,
    end: Vec<String>,
}

pub(crate) fn elf_flags(arch: Arch) -> Vec<String> {
    let mut args = [
        "-pie",
        "--eh-frame-hdr",
        "--hash-style=gnu",
        "-z",
        "noexecstack",
    ]
    .map(str::to_owned)
    .to_vec();
    match arch {
        Arch::Aarch64 => args.push("--fix-cortex-a53-843419".into()),
        Arch::X86_64 => {}
    }
    args
}

impl StaticTarget {
    pub(crate) fn static_args(
        &self,
        arch: Arch,
        mut copy: impl FnMut(&str) -> io::Result<String>,
    ) -> io::Result<Vec<String>> {
        let mut args = elf_flags(arch);
        // Rust std's destructor registrar and glibc's thread-exit hook are
        // weak references. Extract the matching libc member on both targets.
        args.extend([
            "--undefined=__cxa_thread_atexit_impl".into(),
            "-static".into(),
            "--no-dynamic-linker".into(),
            "-z".into(),
            "text".into(),
        ]);
        let pie = &self.static_pie;
        for path in &pie.start {
            args.push(copy(path)?);
        }
        args.push(INPUT_MARKER.into());
        for path in pie
            .libraries
            .iter()
            .chain([&self.unwind, &pie.personality])
            .chain(&pie.end)
        {
            args.push(copy(path)?);
        }
        Ok(args)
    }
}

pub(crate) fn installed_key(
    target: &str,
    editor: &OsStr,
    operands: &[String],
    files: &[(&Path, &ContentHash)],
    absent: &[PathBuf],
) -> io::Result<ContentHash> {
    let mut bytes = Vec::new();
    encoding::write_fixed(
        &mut bytes,
        &(
            INSTALLED_RECIPE_SCHEMA,
            target,
            Path::new(INSTALLED_LINKER),
            editor,
            operands,
            files,
            absent,
        ),
    )?;
    Ok(ContentHash::of_parts(
        "hirsel.installed-link-recipe.v5",
        [bytes.as_slice()],
    ))
}

pub(crate) fn runtime_identity(content: ContentHash) -> ContentHash {
    ContentHash::of_parts("hirsel.core-runtime.v2", [content.0.as_slice()])
}

pub(crate) fn link_closure(link: ContentHash, runtime: ContentHash) -> ContentHash {
    ContentHash::of_parts("hirsel.foreign-link-closure.v1", [&link.0[..], &runtime.0])
}
