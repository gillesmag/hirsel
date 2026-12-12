//! Explicit, offline export from the selected member's direct bindings.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use hirsel_cli_args::{AssetsOption, Request};
use hirsel_pkg::package_content::{Content, Id, Root, archive_digest};
use hirsel_pkg::package_lock::Mode;
use hirsel_pkg::package_workspace::{Edge, Workspace};
use hirsel_pkg_registry::package_lock::Lock;
use hirsel_pkg_registry::package_resolve::Resolution;
use hirsel_pkg_registry::package_sources::PackageSources;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

type Failure = Box<dyn std::error::Error>;

fn content<'a>(resolution: &'a Resolution, id: &Id) -> Option<&'a Content> {
    if let Some(member) = resolution.workspace.members.get(id) {
        return Some(&member.content);
    }
    Some(
        &resolution
            .libraries
            .get(resolution.published.get(id)?)?
            .content,
    )
}

pub(crate) fn note(resolution: &Resolution, id: &Id) -> Option<String> {
    let assets = &content(resolution, id)?.assets;
    if assets.is_empty() {
        return None;
    }
    let bytes: usize = assets.values().map(|b| b.len()).sum();
    let paths = assets
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    let count = assets.len();
    let noun = if count == 1 { "asset" } else { "assets" };
    Some(format!("ships {count} {noun}, {bytes} bytes: {paths}"))
}

fn select(resolution: &mut Resolution, alias: &str) -> Result<(Id, Root), Failure> {
    let workspace = &resolution.workspace;
    let member = &workspace.members[workspace.selected()?];
    let id = member
        .aliases
        .get(alias)
        .ok_or_else(|| {
            format!(
                "{alias:?} is not a direct dependency of {}",
                member.package.id
            )
        })?
        .clone();
    let root = match member.edges[&id] {
        Edge::Published(pin, _) if resolution.published.get(&id) == Some(&pin) => pin,
        Edge::Member if !workspace.members[&id].is_toolchain() => resolution.member_root(&id)?,
        _ => return Err(format!("{alias:?} has no selected library root").into()),
    };
    if content(resolution, &id)
        .ok_or_else(|| format!("missing library {root}"))?
        .assets
        .is_empty()
    {
        return Err(format!("{alias:?} ships no assets").into());
    }
    Ok((id, root))
}

pub fn run(request: Request<AssetsOption>) -> Result<i32, Failure> {
    let directory = Path::new(request.positional.as_deref().unwrap_or("."));
    let mut aliases = BTreeMap::new();
    let mut output = None;
    let mut store = None;
    let mut libraries = None;
    let mut frozen = false;
    for option in request.options {
        match option {
            AssetsOption::AssetFrom(alias) => {
                if aliases.insert(alias.to_ascii_lowercase(), alias).is_some() {
                    return Err("duplicate or case-colliding --from alias".into());
                }
            }
            AssetsOption::Output(path) => output = Some(path),
            AssetsOption::PackageStore(path) => store = Some(path.into()),
            AssetsOption::Libraries(path) => libraries = Some(path),
            AssetsOption::Frozen => frozen = true,
        }
    }
    if aliases.is_empty() {
        return Err("assets export requires --from ALIAS".into());
    }
    let output = output.ok_or("assets export requires --output OUT")?;
    let out = Path::new(&output);
    let parent = out.parent().ok_or("--output needs a directory name")?;
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    let workspace = Workspace::discover(directory)?
        .ok_or("assets export needs a package")?
        .with_library_root(libraries.as_deref().map(Path::new));
    let store = PackageSources::with_transport(store, Mode::FROZEN.transport())?;
    let mut resolution = Resolution::resolve(workspace, store, true)?;
    if frozen {
        Lock::compare(&resolution, Mode::FROZEN)?;
    }
    let mut selected = BTreeMap::new();
    for alias in aliases.into_values() {
        let binding = select(&mut resolution, &alias)?;
        selected.insert(alias, binding);
    }
    fs::create_dir_all(parent)?;
    let stage = tempfile::tempdir_in(parent)?;
    let mut rows = Vec::new();
    for (alias, (id, root)) in selected {
        let package = content(&resolution, &id).ok_or("missing selected library")?;
        for (path, body) in &package.assets {
            let file = stage.path().join(&alias).join(path);
            fs::create_dir_all(file.parent().unwrap())?;
            fs::write(file, body)?;
            let digest = archive_digest(body);
            rows.push(serde_json::json!({
                "alias": alias, "package": id.name, "version": package.version.to_string(),
                "root": root.to_string(), "path": path, "bytes": body.len(),
                "sha256": hirsel_core_ids::hex::encode(&digest),
                "sri": format!("sha256-{}", STANDARD.encode(digest)),
            }));
        }
    }
    fs::write(
        stage.path().join("assets.json"),
        serde_json::to_vec_pretty(&rows)?,
    )?;
    hirsel_durable_publish::durable_publish(stage.path(), out).map_err(|error| {
        format!("--output {output} requires an absent or empty directory: {error}")
    })?;
    Ok(0)
}
