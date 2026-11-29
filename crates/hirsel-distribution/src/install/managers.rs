use super::{Code, Failure, Install, Method, display_path, read_record, refused, shell_quote};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub(super) fn classify(executable: &Path, query: bool) -> Option<Install> {
    nix(executable)
        .or_else(|| brew(executable))
        .or_else(|| checkout(executable))
        .or_else(|| pacman(executable, query))
}

fn external(method: Method, prefix: Option<PathBuf>, detail: String, next: Vec<String>) -> Install {
    refused(
        method,
        prefix,
        Failure::new(Code::ExternallyManaged, detail),
        next,
    )
}

#[derive(Deserialize)]
struct BrewReceipt {
    source: BrewSource,
}

#[derive(Deserialize)]
struct BrewSource {
    path: PathBuf,
    tap: String,
    versions: BrewVersions,
}

#[derive(Deserialize)]
struct BrewVersions {
    stable: Option<String>,
    head: Option<String>,
    version_scheme: Option<u32>,
}

fn brew(executable: &Path) -> Option<Install> {
    let cellar = executable
        .ancestors()
        .find(|path| path.file_name().is_some_and(|name| name == "Cellar"))?;
    let relative = executable.strip_prefix(cellar).ok()?;
    let mut parts = relative.components();
    let formula = parts.next()?.as_os_str().to_str()?;
    let version = parts.next()?.as_os_str().to_str()?;
    if !name(formula) || !executable.is_file() {
        return None;
    }
    let keg = cellar.join(formula).join(version);
    let receipt: BrewReceipt = read_record(&keg.join("INSTALL_RECEIPT.json"), false).ok()?;
    let recorded = receipt.source.path.file_stem()?.to_str()?;
    let tap = &receipt.source.tap;
    let (user, repo) = tap.split_once('/')?;
    let versions = receipt.source.versions;
    let base = version
        .rsplit_once('_')
        .filter(|(_, rev)| !rev.is_empty() && rev.bytes().all(|b| b.is_ascii_digit()))
        .map_or(version, |(base, _)| base);
    let agrees = [versions.stable.as_deref(), versions.head.as_deref()]
        .into_iter()
        .flatten()
        .any(|value| {
            value == version
                || value == base
                || versions
                    .version_scheme
                    .is_some_and(|scheme| value == format!("{scheme}!{base}"))
        });
    if recorded != formula
        || !name(user)
        || !name(repo)
        || !agrees
        || keg.canonicalize().as_deref().ok() != Some(&keg)
    {
        return None;
    }
    let qualified = if tap == "homebrew/core" {
        formula.to_owned()
    } else {
        format!("{tap}/{formula}")
    };
    Some(external(
        Method::Homebrew,
        Some(keg),
        format!(
            "Homebrew formula {qualified} owns {}",
            display_path(executable)
        ),
        vec![format!("brew upgrade {qualified}")],
    ))
}

#[derive(Deserialize)]
struct NixProfile {
    version: u8,
    elements: BTreeMap<String, NixElement>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NixElement {
    active: bool,
    store_paths: Vec<PathBuf>,
    original_url: Option<String>,
}

fn nix(executable: &Path) -> Option<Install> {
    let store = Path::new("/nix/store");
    let name = executable.strip_prefix(store).ok()?.components().next()?;
    let object = store.join(name);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|home| home.join(".local/state")));
    let candidates = [
        home.map(|home| home.join(".nix-profile")),
        state.map(|state| state.join("nix/profile")),
    ];
    for profile in candidates
        .into_iter()
        .flatten()
        .filter(|path| path.is_absolute())
    {
        let Ok(root) = profile.canonicalize() else {
            continue;
        };
        if !root.starts_with(store)
            || root.join("bin/hirsel").canonicalize().as_deref().ok() != Some(executable)
        {
            continue;
        }
        let Ok(manifest) = read_record::<NixProfile>(&root.join("manifest.json"), false) else {
            continue;
        };
        if manifest.version != 3 {
            continue;
        }
        let mut elements = manifest.elements.iter().filter(|(key, value)| {
            name_is_operand(key)
                && value.active
                && value.store_paths.contains(&object)
                && value
                    .original_url
                    .as_ref()
                    .is_some_and(|url| !url.is_empty())
        });
        if let Some((element, _)) = elements.next()
            && elements.next().is_none()
            && let Some(profile) = profile
                .to_str()
                .filter(|path| !path.chars().any(char::is_control))
        {
            return Some(external(
                Method::Nix,
                Some(object),
                "Hirsel belongs to an imperative Nix profile".into(),
                vec![format!(
                    "nix profile upgrade --profile {} {}",
                    shell_quote(profile),
                    shell_quote(element)
                )],
            ));
        }
    }
    let command = format!(
        "nix-store --query --deriver {}",
        shell_quote(&display_path(&object))
    );
    Some(external(
        Method::Nix,
        Some(object),
        "Hirsel belongs to the Nix store. Upgrade the configuration that declares it.".into(),
        vec![command],
    ))
}

fn checkout(executable: &Path) -> Option<Install> {
    for parent in executable.ancestors() {
        let kind = parent.file_name()?.to_str()?;
        if !matches!(kind, "buck-out" | "target") {
            continue;
        }
        let root = parent.parent()?;
        if !root.join("Cargo.toml").is_file()
            || !root.join("crates/hirsel-core-driver/Cargo.toml").is_file()
            || !root.join("tools/install-cargo-toolchain.sh").is_file()
        {
            continue;
        }
        let root_text = shell_quote(&display_path(root));
        let command = if kind == "buck-out" && root.join(".buckroot").is_file() {
            format!("(cd {root_text} && buck2 build //:hirsel-toolchain)")
        } else if kind == "target" {
            let sibling = root.parent()?;
            let candidate = (0..).map(|number| sibling.join(format!("hirsel-toolchain-{number}")))
                .find(|path| matches!(path.symlink_metadata(), Err(error) if error.kind() == std::io::ErrorKind::NotFound))?;
            let script = shell_quote(&display_path(
                &root.join("tools/install-cargo-toolchain.sh"),
            ));
            format!(
                "{script} --prefix {}",
                shell_quote(&display_path(&candidate))
            )
        } else {
            continue;
        };
        return Some(external(
            Method::DevCheckout,
            None,
            format!("Hirsel is a {kind} source build in {}", display_path(root)),
            vec![command],
        ));
    }
    None
}

fn pacman(executable: &Path, query: bool) -> Option<Install> {
    let package = if query {
        let result = Command::new("pacman")
            .args(["-Qqo", "--"])
            .arg(executable)
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        if !result.status.success() {
            return None;
        }
        let package = std::str::from_utf8(&result.stdout)
            .ok()?
            .strip_suffix('\n')?;
        name_is_operand(package).then(|| package.to_owned())?
    } else {
        pacman_local_owner(executable)?
    };
    let sync = query
        && Command::new("pacman")
            .args(["-Qn", "--", &package])
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
    let (detail, command) = if sync {
        (
            format!("pacman package {package} owns {}", display_path(executable)),
            format!("sudo pacman -Syu {package}"),
        )
    } else {
        (
            format!(
                "pacman package {package} owns {}. For foreign packages, rebuild through the original source.",
                display_path(executable)
            ),
            format!("pacman -Qi {package}"),
        )
    };
    Some(external(Method::Pacman, None, detail, vec![command]))
}

fn pacman_local_owner(executable: &Path) -> Option<String> {
    let relative = executable
        .strip_prefix("/")
        .ok()?
        .as_os_str()
        .as_encoded_bytes();
    let mut owners = fs::read_dir("/var/lib/pacman/local")
        .ok()?
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let file = fs::File::open(entry.path().join("files")).ok()?;
            if !BufReader::new(file)
                .split(b'\n')
                .any(|line| line.is_ok_and(|line| line == relative))
            {
                return None;
            }
            let description = fs::read_to_string(entry.path().join("desc")).ok()?;
            let package = description.split_once("%NAME%\n")?.1.lines().next()?;
            name_is_operand(package).then(|| package.to_owned())
        });
    let package = owners.next()?;
    owners.next().is_none().then_some(package)
}

fn name(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+-_.@".contains(&b))
}

fn name_is_operand(value: &str) -> bool {
    name(value) && !value.starts_with('-')
}
