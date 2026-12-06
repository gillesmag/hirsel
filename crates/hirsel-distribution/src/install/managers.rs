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
        let mut install = external(
            Method::DevCheckout,
            None,
            format!("Hirsel is a {kind} source build in {}", display_path(root)),
            vec![command],
        );
        install.commit = git_head_commit(root);
        return Some(install);
    }
    None
}

fn git_head_commit(root: &Path) -> Option<String> {
    let dot_git = root.join(".git");
    let git_dir = if dot_git.is_file() {
        let line = fs::read_to_string(&dot_git).ok()?;
        let path = line.trim().strip_prefix("gitdir:")?.trim();
        let path = Path::new(path);
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            root.join(path)
        }
    } else if dot_git.is_dir() {
        dot_git
    } else {
        return None;
    };
    let head = fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head.trim();
    let sha = if let Some(reference) = head.strip_prefix("ref:") {
        let reference = reference.trim();
        let common = fs::read_to_string(git_dir.join("commondir"))
            .ok()
            .map(|rel| {
                let rel = Path::new(rel.trim());
                if rel.is_absolute() {
                    rel.to_path_buf()
                } else {
                    git_dir.join(rel)
                }
            })
            .unwrap_or_else(|| git_dir.clone());
        fs::read_to_string(git_dir.join(reference))
            .or_else(|_| fs::read_to_string(common.join(reference)))
            .ok()
            .map(|text| text.trim().to_owned())
            .or_else(|| {
                let packed = fs::read_to_string(common.join("packed-refs")).ok()?;
                packed.lines().find_map(|line| {
                    let line = line.trim();
                    if line.is_empty() || line.starts_with('#') || line.starts_with('^') {
                        return None;
                    }
                    let (oid, name) = line.split_once(' ')?;
                    (name.trim() == reference).then(|| oid.trim().to_owned())
                })
            })?
    } else {
        head.to_owned()
    };
    super::valid_hex(&sha, 40).then_some(sha)
}

fn pacman(executable: &Path, query: bool) -> Option<Install> {
    let package = pacman_local_owner(executable)?;
    let sync = query && pacman_sync_package(executable, &package);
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

fn pacman_sync_package(executable: &Path, package: &str) -> bool {
    let command = || {
        #[expect(
            clippy::disallowed_methods,
            reason = "a fixed system tool, run in the installer's own session"
        )]
        let mut command = Command::new("pacman");
        command
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        command
    };
    let agrees = command()
        .args(["-Qqo", "--"])
        .arg(executable)
        .output()
        .is_ok_and(|result| {
            result.status.success() && result.stdout.strip_suffix(b"\n") == Some(package.as_bytes())
        });
    agrees
        && command()
            .args(["-Qn", "--", package])
            .stdout(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_head_commit_resolves_loose_packed_detached_and_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let sha_main = "11".repeat(20);
        let sha_packed = "22".repeat(20);
        let sha_detached = "33".repeat(20);
        fs::create_dir_all(repo.join(".git/refs/heads")).unwrap();
        fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(repo.join(".git/refs/heads/main"), format!("{sha_main}\n")).unwrap();
        assert_eq!(git_head_commit(&repo).as_deref(), Some(sha_main.as_str()));

        // Packed ref fallback.
        fs::write(repo.join(".git/HEAD"), "ref: refs/heads/release\n").unwrap();
        fs::write(
            repo.join(".git/packed-refs"),
            format!("# pack-refs with: peeled\n{sha_packed} refs/heads/release\n"),
        )
        .unwrap();
        assert_eq!(git_head_commit(&repo).as_deref(), Some(sha_packed.as_str()));

        // Detached HEAD.
        fs::write(repo.join(".git/HEAD"), format!("{sha_detached}\n")).unwrap();
        assert_eq!(
            git_head_commit(&repo).as_deref(),
            Some(sha_detached.as_str())
        );

        // Linked git worktree (`gitdir:` file + `commondir`).
        let wt_git = repo.join(".git/worktrees/wt1");
        fs::create_dir_all(&wt_git).unwrap();
        fs::write(wt_git.join("commondir"), "../..\n").unwrap();
        fs::write(wt_git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        let wt = dir.path().join("wt1");
        fs::create_dir_all(&wt).unwrap();
        fs::write(wt.join(".git"), format!("gitdir: {}\n", wt_git.display())).unwrap();
        assert_eq!(git_head_commit(&wt).as_deref(), Some(sha_main.as_str()));
    }
}
