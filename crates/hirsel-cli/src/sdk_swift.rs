//! EMB-5 builds the Apple archives first, then publishes one Swift package.
use crate::sdk_command::Options;
use hirsel_cli_args::{Request, SdkOption};
use hirsel_core_ids::embed::binding_projection;
use hirsel_core_layout::{AppleRecord, Target};
use hirsel_sdk::swift::{self, Slice};
use object::read::archive::ArchiveFile;
use object::{Object, ObjectSection, ObjectSymbol};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

type Error = Box<dyn std::error::Error>;

pub(crate) fn run(request: Request<SdkOption>) -> Result<i32, Error> {
    let flags = &request.options;
    if flags
        .iter()
        .any(|flag| matches!(flag, SdkOption::Target(_)))
    {
        return Err("sdk swift builds every Apple target and refuses --target".into());
    }
    if flags
        .iter()
        .any(|flag| matches!(flag, SdkOption::Runtime(_)))
    {
        return Err(
            "sdk swift uses the installation's per-target embed slots and refuses --runtime".into(),
        );
    }
    let inputs = flags
        .iter()
        .any(|flag| matches!(flag, SdkOption::Inputs(_)));
    let entry = flags.iter().rev().find_map(|flag| match flag {
        SdkOption::Entry(entry) => Some(entry.clone()),
        _ => None,
    });
    let options = Options::read(request)?;
    let out = options
        .out
        .as_ref()
        .ok_or("sdk swift requires --output DIR")?;
    if inputs && entry.is_none() {
        return Err("sdk swift with --inputs requires --entry".into());
    }
    let mut name = if inputs {
        None
    } else {
        if !options.program.is_dir() {
            return Err("sdk swift requires a program directory".into());
        }
        Some(
            match hirsel_pkg::package_workspace::Workspace::discover(&options.program)? {
                Some(workspace) => {
                    hirsel_core_resolve::short_name(&workspace.selected()?.name).to_owned()
                }
                None => "app".into(),
            },
        )
    };
    let work = tempfile::tempdir()?;
    let mut slices: Vec<Slice> = Vec::new();
    let mut projection = Vec::new();
    for apple in Target::ALL.into_iter().filter_map(Target::apple) {
        let dir = work.path().join(apple.xcframework_slice);
        fs::create_dir(&dir)?;
        let archive = dir.join("libprogram.a");
        #[expect(
            clippy::disallowed_methods,
            reason = "re-runs this CLI in the developer's own session"
        )]
        let mut build = Command::new(std::env::current_exe()?);
        build.arg("build");
        if !inputs {
            build.arg(&options.program);
        }
        let output = build
            .args(&options.build)
            .args(["--emit", "staticlib", "--target", apple.triple])
            .arg("-o")
            .arg(&archive)
            .output()?;
        if !output.status.success() {
            use std::io::Write;
            let mut stderr = hirsel_guard::output::stderr().lock();
            stderr.write_all(&output.stdout)?;
            stderr.write_all(&output.stderr)?;
            return Ok(output.status.code().unwrap_or(1));
        }
        if name.is_none() {
            let entry = entry
                .as_deref()
                .and_then(crate::definition_path::parse)
                .expect("the build resolved its entry");
            name = Some(hirsel_core_resolve::short_name(&entry.0.package.name).to_owned());
        }
        let slice = read_slice(apple, archive)?;
        let current = binding_projection(&slice.manifest)?;
        if let Some(first) = slices.first() {
            if current != projection {
                return Err(format!(
                    "TargetDependentEntries({}, {})",
                    first.apple.triple, apple.triple
                )
                .into());
            }
        } else {
            projection = current;
        }
        slices.push(slice);
    }
    publish(
        out,
        &name.expect("an Apple slice supplied the package name"),
        &projection,
        &slices,
    )?;
    Ok(0)
}

fn read_slice(apple: &'static AppleRecord, archive: PathBuf) -> Result<Slice, Error> {
    let bytes = fs::read(&archive)?;
    let file = ArchiveFile::parse(bytes.as_slice())?;
    let mut members = file.members();
    // The archive writer puts the exports and entry before the program,
    // foreign and runtime members.
    let exports = members.next().ok_or("missing archive exports")??;
    let entry = members.next().ok_or("missing archive entry")??;
    let exports = object::File::parse(exports.data(bytes.as_slice())?)?;
    let entry = object::File::parse(entry.data(bytes.as_slice())?)?;
    let anchor = exports
        .symbols()
        .filter_map(|symbol| symbol.name().ok())
        .find_map(|symbol| symbol.strip_prefix("_hirsel_embed_v3_anchor_"))
        .ok_or("missing archive anchor")?;
    if anchor.len() != 16 || !anchor.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("invalid archive anchor".into());
    }
    let manifest = entry
        .section_by_name(hirsel_core_driver::native_entry::APPLE_MANIFEST_SECTION)
        .ok_or("missing archive manifest")?
        .data()?
        .to_vec();
    Ok(Slice {
        apple,
        archive,
        manifest,
        digest: Sha256::digest(&bytes).into(),
        anchor: anchor.to_owned(),
    })
}

fn publish(out: &Path, name: &str, projection: &[u8], slices: &[Slice]) -> Result<(), Error> {
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let package = swift::generate(
        name,
        projection,
        slices,
        hirsel_bundled::FRAME_SCHEMA,
        parent,
    )?;
    fs::create_dir_all(parent)?;
    let staging = tempfile::tempdir_in(parent)?;
    let root = staging.path();
    let manifests = root.join("manifests");
    fs::create_dir(&manifests)?;
    fs::write(root.join("projection.json"), projection)?;
    for (path, source) in package.files {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, source)?;
    }
    let xcframework = root.join(package.bundle);
    let archive = package.archive;
    for slice in slices {
        let row = slice.apple.xcframework_slice;
        let directory = xcframework.join(row);
        let headers = directory.join("Headers");
        fs::create_dir_all(&headers)?;
        fs::copy(&slice.archive, directory.join(&archive))?;
        for header in ["hirsel_embed.h", "hirsel_product.h"] {
            fs::copy(slice.archive.with_file_name(header), headers.join(header))?;
        }
        fs::write(manifests.join(format!("{row}.json")), &slice.manifest)?;
    }
    hirsel_durable_publish::durable_publish(&root, out)?;
    Ok(())
}
