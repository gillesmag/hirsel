//! Bind the reviewed native archives to the distribution's shipped Linux kit.
#[path = "../../crates/hirsel-core-driver/src/tool_inputs/kit_identity.rs"]
mod kit_identity;

use hirsel_core_ids::ContentHash;
use hirsel_core_layout::Target;
use hirsel_native_link::link_closure;
use kit_identity::{INPUT_MARKER, INSTALLED_LINKER, StaticTarget};
use std::{
    env,
    ffi::OsStr,
    fs, io,
    path::{Path, PathBuf},
};

fn main() -> io::Result<()> {
    let [kit, runtime, output]: [PathBuf; 3] = env::args_os()
        .skip(1)
        .map(PathBuf::from)
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| io::Error::other("expected kit, shipped runtime and output"))?;
    let kit = kit.canonicalize()?;
    let target = Target::X86_64Linux;
    let triple = target.triple();
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(kit.join("manifest.json"))?)?;
    let row: StaticTarget = serde_json::from_value(manifest["targets"][triple].clone())?;
    let operands = row.static_args(target.arch(), |member| {
        Ok(format!("link/kit/{triple}/{member}"))
    })?;
    let args: Vec<_> = operands
        .iter()
        .map(|arg| match arg.strip_prefix("link/kit/") {
            Some(path) => kit
                .join(path)
                .to_str()
                .map(str::to_owned)
                .ok_or_else(|| io::Error::other("non-UTF-8 kit path")),
            None => Ok(arg.clone()),
        })
        .collect::<io::Result<_>>()?;
    let closure = link_closure::closure(&args, INPUT_MARKER, true)?;
    if !closure.absent.is_empty() {
        return Err(io::Error::other(
            "the shipped static recipe requires a filesystem search",
        ));
    }
    let hash = |path: &Path| fs::read(path).map(|bytes| ContentHash::of_bytes(&bytes));
    let mut files = Vec::new();
    for path in closure.files {
        let member = path.strip_prefix(&kit).map_err(io::Error::other)?;
        files.push((Path::new("link/kit").join(member), hash(&path)?));
    }
    files.push((PathBuf::from(INSTALLED_LINKER), hash(&kit.join("ld.lld"))?));
    let placed = files
        .iter()
        .map(|(p, h)| (p.as_path(), h))
        .collect::<Vec<_>>();
    let editor = OsStr::new(link_closure::ELF_EDITOR);
    let link = kit_identity::installed_key(triple, editor, &operands, &placed, &closure.absent)?;
    let runtime = kit_identity::runtime_identity(hash(&runtime)?);
    fs::write(
        output,
        kit_identity::link_closure(link, runtime).to_string(),
    )
}
