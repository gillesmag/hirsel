//! The compiler's source: every file that decides what the compiler emits,
//! hashed when the toolchain is built (docs/building.md, "Compiler identity").
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// What the digest covers beyond the crate closure, from compiler_source.toml,
/// the one list the Buck generator (tools/buck2/compiler_source.py) also reads.
pub struct Lists {
    /// The pins the compiler is built with.
    pub pins: Vec<String>,
    /// Directories outside the closure that a closure crate's build script compiles.
    pub extra: Vec<String>,
    /// Crate subdirectories that build no part of the compiler.
    pub skipped: Vec<String>,
}

pub fn lists() -> Lists {
    let text = include_str!("compiler_source.toml");
    let array =
        |key| string_array(text, key).unwrap_or_else(|e| panic!("compiler_source.toml: {e}"));
    Lists {
        pins: array("pins"),
        extra: array("extra"),
        skipped: array("skipped"),
    }
}

/// The strings of the top-level TOML array `key = ["...", ...]`, which may
/// span lines.
fn string_array(text: &str, key: &str) -> Result<Vec<String>, String> {
    let mut lines = text.lines().map(|line| strip_comment(line).trim());
    let mut value = loop {
        let line = lines.next().ok_or_else(|| format!("no {key}"))?;
        if let Some((k, v)) = split_assignment(line)
            && k == key
        {
            break v.to_owned();
        }
    };
    while !value.ends_with(']') {
        let line = lines
            .next()
            .ok_or_else(|| format!("{key}: unterminated array"))?;
        value.push_str(line);
    }
    let mut rest = value
        .strip_prefix('[')
        .ok_or_else(|| format!("{key} is not an array"))?
        .trim_start();
    let mut items = Vec::new();
    while rest != "]" {
        let (item, next) = parse_leading_string(rest)?;
        items.push(item);
        let next = next.trim_start();
        rest = next.strip_prefix(',').unwrap_or(next).trim_start();
    }
    Ok(items)
}

/// The workspace crates `crate_dir` (repository-relative) compiles from:
/// itself and its path dependencies, normal and build, on every target,
/// transitively. Dev-dependencies build tests only.
pub fn closure(root: &Path, crate_dir: &str) -> io::Result<Vec<String>> {
    let mut crates = Vec::new();
    let mut pending = vec![crate_dir.to_owned()];
    while let Some(dir) = pending.pop() {
        if crates.contains(&dir) {
            continue;
        }
        let manifest_path = root.join(&dir).join("Cargo.toml");
        let text = fs::read_to_string(&manifest_path)?;
        for path in manifest_path_deps(&text)
            .map_err(|msg| io::Error::other(format!("{}: {msg}", manifest_path.display())))?
        {
            pending.push(normal(&format!("{dir}/{path}")));
        }
        crates.push(dir);
    }
    crates.sort();
    Ok(crates)
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Section {
    Other,
    /// `[dependencies]`, `[build-dependencies]`, `[target.<...>.dependencies]`,
    /// or `[target.<...>.build-dependencies]`.
    Deps,
    /// `[dependencies.<pkg>]`, `[build-dependencies.<pkg>]`,
    /// `[target.<...>.dependencies.<pkg>]`, or `[target.<...>.build-dependencies.<pkg>]`.
    DepSubtable,
}

/// Extract `path` strings from Cargo normal and build dependency tables across
/// all targets without pulling in a general TOML parser crate.
fn manifest_path_deps(text: &str) -> Result<Vec<String>, String> {
    let mut paths = Vec::new();
    let mut section = Section::Other;
    for raw_line in text.lines() {
        let line = strip_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            section = parse_section_header(line)?;
            continue;
        }
        match section {
            Section::Other => {}
            Section::DepSubtable => {
                if let Some((key, value)) = split_assignment(line)
                    && key == "path"
                {
                    paths.push(parse_toml_string(value.trim())?);
                }
            }
            Section::Deps => {
                if let Some((lhs, rhs)) = split_assignment(line) {
                    let keys = parse_key_path(lhs)?;
                    if keys.len() >= 2 && keys.last().map(String::as_str) == Some("path") {
                        paths.push(parse_toml_string(rhs.trim())?);
                    } else if let Some(inner) = rhs.trim().strip_prefix('{') {
                        let inner = inner
                            .strip_suffix('}')
                            .ok_or_else(|| format!("unterminated inline table: {line}"))?;
                        if let Some(path) = inline_table_path(inner)? {
                            paths.push(path);
                        }
                    }
                }
            }
        }
    }
    Ok(paths)
}

fn parse_section_header(line: &str) -> Result<Section, String> {
    if line.starts_with("[[") {
        // Array-of-tables headers (`[[bin]]`, `[[test]]`, `[[example]]`, ...) are never deps.
        return Ok(Section::Other);
    }
    let header = line
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .ok_or_else(|| format!("malformed table header: {line}"))?;
    let keys = parse_key_path(header)?;
    let is_dep_kind = |k: &str| matches!(k, "dependencies" | "build-dependencies");
    Ok(match keys.as_slice() {
        [kind] if is_dep_kind(kind) => Section::Deps,
        [kind, _] if is_dep_kind(kind) => Section::DepSubtable,
        [target, _, kind] if target == "target" && is_dep_kind(kind) => Section::Deps,
        [target, _, kind, _] if target == "target" && is_dep_kind(kind) => Section::DepSubtable,
        _ => Section::Other,
    })
}

/// Remove `# ...` comments outside quoted strings.
fn strip_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut i = 0;
    let mut in_single = false;
    let mut in_double = false;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' if !in_double => in_single = !in_single,
            b'"' if !in_single => in_double = !in_double,
            b'\\' if in_double => {
                i += 1;
            }
            b'#' if !in_single && !in_double => return &line[..i],
            _ => {}
        }
        i += 1;
    }
    line
}

/// Split `key = value` at the first `=` outside quotes.
fn split_assignment(line: &str) -> Option<(&str, &str)> {
    let bytes = line.as_bytes();
    let mut i = 0;
    let mut in_single = false;
    let mut in_double = false;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' if !in_double => in_single = !in_single,
            b'"' if !in_single => in_double = !in_double,
            b'\\' if in_double => {
                i += 1;
            }
            b'=' if !in_single && !in_double => {
                return Some((line[..i].trim(), line[i + 1..].trim()));
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Parse a dotted TOML key path such as `target.'cfg(unix)'.build-dependencies`.
fn parse_key_path(input: &str) -> Result<Vec<String>, String> {
    let mut keys = Vec::new();
    let mut rest = input.trim();
    while !rest.is_empty() {
        let (key, next) = if rest.starts_with('"') || rest.starts_with('\'') {
            parse_leading_string(rest)?
        } else {
            let end = rest.find('.').unwrap_or(rest.len());
            (rest[..end].trim().to_owned(), &rest[end..])
        };
        if key.is_empty() {
            return Err(format!("empty key segment in {input:?}"));
        }
        keys.push(key);
        rest = next.trim();
        if let Some(after_dot) = rest.strip_prefix('.') {
            rest = after_dot.trim();
            if rest.is_empty() {
                return Err(format!("trailing dot in key path {input:?}"));
            }
        } else if !rest.is_empty() {
            return Err(format!("unexpected trailing tokens in key path {input:?}"));
        }
    }
    Ok(keys)
}

/// Extract `path = "..."` from the interior of a TOML inline table `{ ... }`.
fn inline_table_path(inner: &str) -> Result<Option<String>, String> {
    let mut start = 0;
    let bytes = inner.as_bytes();
    let mut i = 0;
    let mut in_single = false;
    let mut in_double = false;
    let mut bracket_depth: usize = 0;
    let mut brace_depth: usize = 0;
    while i <= bytes.len() {
        let at_end = i == bytes.len();
        let is_sep = !at_end
            && !in_single
            && !in_double
            && bracket_depth == 0
            && brace_depth == 0
            && bytes[i] == b',';
        if at_end || is_sep {
            let entry = inner[start..i].trim();
            if !entry.is_empty()
                && let Some((key, value)) = split_assignment(entry)
                && key == "path"
            {
                return Ok(Some(parse_toml_string(value.trim())?));
            }
            start = i + 1;
        } else {
            match bytes[i] {
                b'\'' if !in_double => in_single = !in_single,
                b'"' if !in_single => in_double = !in_double,
                b'\\' if in_double => {
                    i += 1;
                }
                b'[' if !in_single && !in_double => bracket_depth += 1,
                b']' if !in_single && !in_double => bracket_depth = bracket_depth.saturating_sub(1),
                b'{' if !in_single && !in_double => brace_depth += 1,
                b'}' if !in_single && !in_double => brace_depth = brace_depth.saturating_sub(1),
                _ => {}
            }
        }
        i += 1;
    }
    Ok(None)
}

fn parse_toml_string(input: &str) -> Result<String, String> {
    let (value, rest) = parse_leading_string(input)?;
    if !rest.trim().is_empty() {
        return Err(format!("trailing tokens after string: {input:?}"));
    }
    Ok(value)
}

fn parse_leading_string(input: &str) -> Result<(String, &str), String> {
    if let Some(rest) = input.strip_prefix('\'') {
        let end = rest
            .find('\'')
            .ok_or_else(|| format!("unterminated literal string: {input:?}"))?;
        return Ok((rest[..end].to_owned(), &rest[end + 1..]));
    }
    let Some(rest) = input.strip_prefix('"') else {
        return Err(format!("expected quoted string, found {input:?}"));
    };
    let mut out = String::new();
    let mut chars = rest.char_indices();
    while let Some((idx, ch)) = chars.next() {
        match ch {
            '"' => return Ok((out, &rest[idx + 1..])),
            '\\' => {
                let (_, esc) = chars
                    .next()
                    .ok_or_else(|| format!("unterminated escape in {input:?}"))?;
                match esc {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    other => return Err(format!("unsupported escape \\{other} in {input:?}")),
                }
            }
            other => out.push(other),
        }
    }
    Err(format!("unterminated basic string: {input:?}"))
}

/// `a/b/../c` as `a/c`.
fn normal(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    parts.join("/")
}

/// The repository-relative files the source digest covers: the [`Lists`]
/// pins, and every file under its extra directories and each closure crate
/// except its skipped directories. Names starting with `.` and Buck build files are skipped: a
/// build recipe, like a profile, does not change what the compiler emits.
/// Sorted.
pub fn files(root: &Path, crate_dir: &str) -> io::Result<Vec<String>> {
    let lists = lists();
    let mut files = lists.pins.clone();
    for dir in roots(root, crate_dir, &lists)? {
        walk(root, &dir, true, &lists.skipped, &mut files)?;
    }
    files.sort();
    files.dedup();
    Ok(files)
}

/// The closure crates' directories and the extra directories.
fn roots(root: &Path, crate_dir: &str, lists: &Lists) -> io::Result<Vec<String>> {
    let mut dirs = closure(root, crate_dir)?;
    dirs.extend(lists.extra.iter().cloned());
    Ok(dirs)
}

fn walk(
    root: &Path,
    dir: &str,
    top: bool,
    skipped: &[String],
    files: &mut Vec<String>,
) -> io::Result<()> {
    for entry in fs::read_dir(root.join(dir))? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name
            .to_str()
            .ok_or_else(|| io::Error::other(format!("{dir}: a non-UTF-8 name")))?;
        if name.starts_with('.') || name == "BUCK" || (top && skipped.iter().any(|s| s == name)) {
            continue;
        }
        let path = format!("{dir}/{name}");
        // Buck lays inputs out as symbolic links: follow them.
        if fs::metadata(entry.path())?.is_dir() {
            walk(root, &path, false, skipped, files)?;
        } else {
            files.push(path);
        }
    }
    Ok(())
}

/// SHA-256 over the domain and each file's name and bytes, each framed by its
/// u64 LE length, in [`files`] order. Also the paths a change to any of them
/// shows in: the pins and the directories walked.
pub fn digest(root: &Path, crate_dir: &str) -> io::Result<([u8; 32], Vec<PathBuf>)> {
    let mut hash = Sha256::new();
    hash.update(b"hirsel.compiler-source.v1");
    for file in files(root, crate_dir)? {
        let bytes = fs::read(root.join(&file))?;
        hash.update((file.len() as u64).to_le_bytes());
        hash.update(file.as_bytes());
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(&bytes);
    }
    let lists = lists();
    let watched = lists
        .pins
        .iter()
        .cloned()
        .chain(roots(root, crate_dir, &lists)?)
        .map(|p| root.join(p))
        .collect();
    Ok((hash.finalize().into(), watched))
}

#[cfg(test)]
mod tests {
    /// What decides the compiler's output is in its source digest: the LLVM
    /// and kit pins, a dependency crate's sources, hirsel-llvm's bridge. A
    /// crate's tests and a Buck build file are not.
    #[test]
    fn the_source_digest_covers_the_pins_and_the_closure() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let write = |path: &str, text: &str| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        for pin in super::lists().pins {
            write(&pin, &pin);
        }
        write(
            "crates/hirsel-core-driver/Cargo.toml",
            "[dependencies]\na = { path = \"../a\" }\n[dev-dependencies]\nt = { path = \"../t\" }\n",
        );
        write(
            "crates/a/Cargo.toml",
            "[target.'cfg(unix)'.build-dependencies]\nb = { path = \"../b\" }\n",
        );
        write("crates/a/src/lib.rs", "a");
        write("crates/b/Cargo.toml", "");
        write("crates/b/build.rs", "b");
        write("crates/hirsel-llvm/bridge/pass.cpp", "pass");
        write("tools/native-toolchain/darwin/Foundation.symbols", "base");
        let digest = || super::digest(root, "crates/hirsel-core-driver").unwrap().0;
        let first = digest();
        let mut seen = vec![first];
        for (path, text) in [
            ("tools/native-toolchain/llvm-23.lock", "llvm_version 23.1.6"),
            ("tools/native-toolchain/native.lock.json", "{}"),
            ("crates/a/src/lib.rs", "a2"),
            ("crates/b/build.rs", "b2"),
            ("crates/hirsel-llvm/bridge/pass.cpp", "pass2"),
            (
                "tools/native-toolchain/darwin/Foundation.symbols",
                "SDK exports",
            ),
            ("crates/a/src/new.rs", "new"),
        ] {
            write(path, text);
            let next = digest();
            assert!(!seen.contains(&next), "{path} is not in the digest");
            seen.push(next);
        }
        let last = *seen.last().unwrap();
        for path in [
            "crates/a/tests/law.rs",
            "crates/a/src/BUCK",
            "crates/t/src/lib.rs",
        ] {
            write(path, "x");
            assert_eq!(digest(), last, "{path} is in the digest");
        }
    }

    #[test]
    fn manifest_path_deps_handles_tables_targets_comments_and_ignores_dev_and_bins() {
        let manifest = r#"
[package]
name = "demo"
# path = "../ignored-comment"

[[bin]]
name = "demo"
path = "src/main.rs"

[dependencies]
inline = { version = "1", features = ["a", "b"], path = "../inline" } # comment
dotted.path = '../dotted'
registry = "1.0"

[dependencies.sub]
path = "../sub"
default-features = false

[build-dependencies]
build_dep = { path = "../build-dep" }

[target.'cfg(any(target_os = "linux", target_os = "macos"))'.dependencies]
plat = { path = "../plat", features = ["x"] }

[target."cfg(target_os = \"linux\")".build-dependencies.linux_build]
path = "../linux-build"

[dev-dependencies]
dev_only = { path = "../dev-only" }

[target.'cfg(unix)'.dev-dependencies]
target_dev = { path = "../target-dev" }
"#;
        let parsed = super::manifest_path_deps(manifest).unwrap();
        assert_eq!(
            parsed,
            vec![
                "../inline",
                "../dotted",
                "../sub",
                "../build-dep",
                "../plat",
                "../linux-build",
            ]
        );
    }
}
